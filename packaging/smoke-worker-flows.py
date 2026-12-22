#!/usr/bin/env python3
"""Exercise owner and paired CLIs together using only a disposable profile and offline providers."""

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import uuid


ROOT = Path(__file__).resolve().parents[1]


def require(condition, failure):
    if not condition:
        raise RuntimeError(failure)


def until(read, description):
    end = time.monotonic() + 25
    while True:
        value = read()
        if value:
            return value
        require(time.monotonic() < end, f"Timed out waiting for {description}")
        time.sleep(0.1)


def track_profile(profiles, root, config, cwd, cli):
    """Register only directories created here, never an existing installation."""
    config = config.copy()
    profile = Path(config["RUCA_HOME"])
    require(profile in (root / "profile", root / "origin" / "profile")
            and profile.parent.resolve(strict=True) == profile.parent,
            "Expected a disposable smoke profile")
    profile.mkdir(mode=0o700)
    sessions = profile / "sessions"
    sessions.mkdir(mode=0o700)
    original = sessions.stat()

    def session(*args):
        require(sessions.resolve(strict=True) == sessions
                and os.path.samestat(original, sessions.stat()),
                "The disposable session directory changed")
        return cli("ruca-session", *args, config=config, cwd=cwd)

    profiles.append((profile.relative_to(root), session))


def stop_workers(profiles):
    failures = []
    for name, session in reversed(profiles):
        try:
            rows = json.loads(session("list"))
            require(isinstance(rows, list), "Expected a session list")
        except Exception as error:
            failures.append(f"{name} list: {error}")
            continue
        for row in rows:
            try:
                if row["state"] in ("starting", "running"):
                    # The session owner stops its process tree and the CLI
                    # waits for it. A detached worker is not a host child.
                    session("stop", str(uuid.UUID(row["id"])))
            except Exception as error:
                failures.append(f"{name} stop: {error}")
    return failures


def verify(binaries, root):
    profiles = []
    try:
        exercise(binaries, root, profiles)
    finally:
        # All host contexts have unwound. Stop the detached workers before
        # TemporaryDirectory removes either profile's session databases.
        original = sys.exc_info()[1]
        failures = stop_workers(profiles)
        if failures:
            message = "Worker cleanup failed:\n" + "\n".join(failures)
            if original is None:
                raise RuntimeError(message)
            print(message, file=sys.stderr)


def exercise(binaries, root, profiles):
    workspace = root / "sample"
    home = root / "home"
    providers = root / "fixtures"
    for path in (workspace, home, providers):
        path.mkdir(mode=0o700)
    profile = root / "profile"
    # Do not inherit a user's provider, Git or Ruca configuration.
    env = {"HOME": str(home), "RUCA_HOME": str(profile), "TMPDIR": str(root),
           "PATH": f"{providers}:/usr/bin:/bin", "LANG": "C", "SHELL": "/bin/sh"}
    gemini = providers / "gemini"
    shutil.copyfile(ROOT / "crates/ruca-sessions/tests/fixtures/image-provider.py", gemini)
    gemini.chmod(0o700)
    claude = providers / "claude"
    claude.write_text("#!/bin/sh\nset -eu\ncat >last-prompt\necho turn >>turns\n" +
                      """echo '{"type":"result","subtype":"success","is_error":false,"session_id":"2bf93430-f394-4fc1-8769-bb49ee59e99a","result":"ok"}'\n""")
    claude.chmod(0o700)

    def cli(program, *args, config=env, cwd=workspace):
        output = subprocess.run([binaries / program, *args], cwd=cwd, env=config,
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=30)
        require(output.returncode == 0, f"{program} failed: {output.stderr.decode(errors='replace')[:700]}")
        return output.stdout.decode().strip()

    track_profile(profiles, root, env, workspace, cli)

    def owner(*args):
        return cli("ruca-session", *args)

    @contextmanager
    def host(*grants, config=env, cwd=workspace):
        owner_profile = Path(config["RUCA_HOME"])
        link = owner_profile / f"{uuid.uuid4()}.link"
        with subprocess.Popen([binaries / "ruca-host", "--listen", "127.0.0.1:0",
                               "--identity-file", owner_profile / "host.db",
                               "--pairing-file", link, *grants], cwd=cwd, env=config,
                              stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL) as proc:
            try:
                def ready():
                    require(proc.poll() is None, "Test host stopped before publishing its local link")
                    return link.is_file()

                until(ready, "local pairing")

                def remote(*args):
                    raw = cli("ruca-remote", "--pairing-file", link, *args, config=config, cwd=cwd)
                    if args[:2] == ("workspace-space", "stream") or args[0] == "cleanup-scan-stream":
                        return [json.loads(line) for line in raw.splitlines()]
                    response = json.loads(raw)
                    require(response.get("ok") is True, "The test host refused the request")
                    return response["result"]

                remote.link = link
                yield remote
            finally:
                if proc.poll() is None:
                    proc.terminate()
                    try:
                        proc.wait(5)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait()

    cli("ruca", "repo", "add", "--path", workspace, "--kind", "folder")
    report = workspace / "report 한글.md"
    report.write_text("Only the owner reads these bytes.", encoding="utf-8")
    with host("--share-folder", workspace, "--share-host-paths", workspace,
              "--share-workspace-space", workspace, "--share-host-diagnostics",
              "--diagnose-workspace", workspace) as remote:
        folder = remote("folder-workspaces")["folderWorkspaces"][0]
        require(remote("folder-show", folder["id"])["folderWorkspace"] == folder,
                "The folder selector did not return the saved record")
        paths = remote("host-paths-exist", "--worktree", workspace, "--files-only",
                       report, workspace, workspace / "absent", home / "outside")
        require(paths == [{"exists": True}, {"exists": False}, {"exists": False},
                          {"error": "file_unavailable"}], "Absolute path lookup exceeded the grant")
        options = remote("agent-models", "claude", "--worktree-id", f"folder:{folder['id']}")
        require(options["source"] == "built-in" and options["origin"] == "unknown"
                and any(row["id"] == "sonnet" for row in options["models"]),
                "No native Claude picker choices")
        require(not (workspace / "turns").exists(), "Model discovery ran the provider")
        frames = remote("workspace-space", "stream", "--scan-id", "review")
        require(frames[0]["progress"]["scannedWorktreeCount"] == 0
                and frames[-2]["progress"]["scannedWorktreeCount"] == 1
                and frames[-1]["kind"] == "result"
                and frames[-1]["result"]["analysis"]["worktreeCount"] == 1,
                "The workspace analysis did not finish with exactly one approved root")
        cached = remote("workspace-space", "cached")
        require(cached["worktreeCount"] == 1 and report.name not in json.dumps(cached, ensure_ascii=False),
                "The summary cache lost the scan or exposed individual file names")
    print("Folder metadata, scoped path checks, model discovery and storage progress passed.")
    bot = owner("bot", "register", "--cwd", workspace, "--name", "Review",
                "--purpose", "Review the example", "--provider", "claude")
    owner("bot", "save-prompt", bot, "--name", "review", "--prompt", "Review the example")
    run = json.loads(owner("run", "create", "--objective", "Review"))["id"]
    task = json.loads(owner("run", "task-add", run, "--bot", bot, "--saved", "review"))["id"]
    worker = json.loads(owner("run", "start", run, task, "--wait"))
    require(worker["task"]["state"] == "completed", "The local provider fixture failed")
    chat = owner("chat", "new", "--provider", "gemini", "--cwd", workspace)
    image = json.loads(owner("chat", "attachment", "upload", chat,
                             ROOT / "crates/ruca-desktop/assets/ruca.png"))["id"]

    with host("--ask-run-mail", workspace, run, task, "--answer-run-mail", workspace, run,
              "--share-run-transcript", f"{run}:{task}",
              "--manage-run-workers", workspace, "--answer-agent-approval", chat) as remote:
        mail = ["run-mail", "--worktree", workspace, "--run", run]
        worker_action = ["run", "--worktree", workspace]
        remote(*worker_action, "worker-retain", run, task)
        brief = remote(*worker_action, "brief", run, task)
        require(brief == json.loads(owner("run", "brief", run, task))
                and brief["preamble"].endswith("Review the example"), "Incorrect dispatch brief")
        locate = [*worker_action, "party-location", run, f"dispatch:{task}"]
        require(remote(*locate)["location"]["sessionId"] == worker["task"]["chat"],
                "Incorrect worker conversation")
        send = [*mail, "ask", "--from", f"dispatch:{task}", "--question", "Use the fixture?",
                "--request-id", str(uuid.uuid4())]
        question = remote(*send)["messageId"]
        require(remote(*send)["messageId"] == question, "Retry created a second question")
        require(remote(*mail, "check", "--peek")["count"] == 1, "Missing question")
        require(remote(*mail, "check")["count"] == 1, "Peek consumed the question")
        require(remote(*mail, "check")["count"] == 0, "The question remained unread")
        answer = [*mail, "reply", "--id", question, "--body", "Yes"]
        require(not remote(*answer)["duplicate"] and remote(*answer)["duplicate"],
                "The host did not recognize a replay")
        resumed = json.loads(owner("run-mail", "--run", run, "ask", "--from",
                                   f"dispatch:{task}", "--resume", question))
        require(resumed["answer"] == "Yes", "The worker did not receive its answer")
        remote(*worker_action, "worker-release", run, task)
        require(remote(*locate)["lost"] == "chat", "Released worker remained addressable")
        require(json.loads(owner("run", "worker", run, task))["answer"] == "ok",
                "Release discarded the original worker output")
        print("Run mail, one-time reply and release with retained output passed.")

        owner("chat", "send", chat, "--prompt", "approval:single", "--attach-image",
              image, "--interactive-approvals")
        offered = until(lambda: remote("chat", chat, "approvals")["approvals"], "ACP permission")[0]
        require({o["kind"] for o in offered["options"]} == {"allow_once", "reject_once"},
                "Unexpected option types")
        decision = ["chat", chat, "respond-to-approval", "--item-id", offered["itemId"],
                    "--turn-id", offered["turnId"], "--expected-revision", str(offered["revision"]),
                    "--option-id", "reject", "--request-id", str(uuid.uuid4())]
        require(not remote(*decision)["replayed"], "First response was already used")
        until(lambda: json.loads(owner("chat", "history", chat))[-1]["state"] == "completed",
              "offline Gemini completion")
        receipt = remote(*decision)
        require(receipt["replayed"] and receipt["status"] == "written", "Lost decision receipt")
        sent = (workspace / "decisions.jsonl").read_text().splitlines()
        require(len(sent) == 1 and json.loads(sent[0])["optionId"] == "reject",
                "Unexpected delivery to the provider")
        print("Interactive one-time decision and durable receipt passed.")

    activity = ["agent-activity", "--worktree", workspace]
    pane = f"chat:{chat}"
    with host("--share-agent-chat", chat, "--edit-activity-marks", workspace,
              "--share-worktree-ps", workspace, "--share-activity-context", workspace) as remote:
        hit = remote("chat", chat, "find", "FIXTURE reply")
        require(hit["totalMatches"] == 1, "Find did not locate the settled provider response")
        require(json.loads(owner("chat", "find", chat, "FIXTURE reply"))["match"] == hit["match"],
                "The local and paired search selected different text")
        first = remote(*activity, "marks")
        agents = remote("worktree-ps")["worktrees"][0]["agents"]
        row = next(a for a in agents if a["paneKey"] == pane)
        seen = remote(*activity, "set-read", "--pane-key", pane, "--read", "true",
                      "--up-to-timestamp", str(row["updatedAt"]))
        delta = remote(*activity, "marks", "--epoch", first["epoch"],
                       "--since-revision", str(first["revision"]))
        require(not delta["reset"] and seen["revision"] == delta["revision"]
                and delta["marks"]["acknowledgedAgentsByPaneKey"][pane] == row["updatedAt"],
                "Read cutoff did not reach the requesting client")
        patch = {"manuallyUnreadTurnsByPaneKey": {pane: row["stateStartedAt"]}}
        remote(*activity, "mark", "--patch", json.dumps(patch))
        agents = remote("worktree-ps")["worktrees"][0]["agents"]
        require(next(a for a in agents if a["paneKey"] == pane)["unread"],
                "Marking a selected turn unread did not update worktree activity")
        cleared = remote(*activity, "clear", "--pane-key", pane)
        require(pane not in remote(*activity, "orchestration")["contexts"],
                "A personal chat was incorrectly assigned to a run")
    with host("--share-activity-marks", workspace, "--share-worktree-ps", workspace) as remote:
        restored = remote(*activity, "marks")
        require(restored["revision"] == cleared["revision"] and restored["epoch"] == first["epoch"],
                "Activity state changed across a host restart")
        agents = remote("worktree-ps")["worktrees"][0]["agents"]
        require(next(a for a in agents if a["paneKey"] == pane)["activityCleared"],
                "Activity clear was not applied to the selected chat")
    print("Local and paired search, read cutoffs, manual unread, clear and restart passed.")

    sleep = ["worktree-sleep", workspace, "--mark-chats-asleep"]
    with host("--sleep-worktree", workspace, "--sleep-worktree-chat", chat) as remote:
        approval = remote(*sleep)["approval"]
        require(remote(*sleep, "--approval", approval, "--cancel")["phase"] == "canceled",
                "The sleep preview could not be canceled")
        require(not json.loads(owner("chat", "sleeping")), "Canceled preview hid a conversation")
    with host("--sleep-worktree", workspace, "--sleep-worktree-chat", chat) as remote:
        snapshot = remote(*sleep)
        require(snapshot["chatIds"] == [chat] and not snapshot["applied"], "Wrong sleep selection")
        apply = [*sleep, "--approval", snapshot["approval"]]
        require(remote(*apply)["applied"] and remote(*apply)["replayed"], "Sleep could not be replayed")
    require([entry["id"] for entry in json.loads(owner("chat", "sleeping"))] == [chat],
            "The sleeping chat was not retained across restart")
    require(json.loads(owner("chat", "wake", chat))["changed"], "The chat was not woken")
    require(not json.loads(owner("chat", "wake", chat))["changed"], "Repeated wake changed state")
    require(len(json.loads(owner("chat", "history", chat))) == 1, "Wake replayed a provider turn")
    print("Workspace sleep, explicit wake and history preservation passed.")

    batch = owner("chat", "new", "--provider", "claude", "--cwd", workspace)
    # Cargo may hard-link the binary into deps/. Use a private installation,
    # as the host requires a worker with one link and a fixed identity.
    worker_exe = root / "ruca-session"
    shutil.copyfile(binaries / "ruca-session", worker_exe)
    worker_exe.chmod(0o700)
    grant = ["--control-agent-chat", batch, "--chat-session-worker", worker_exe]
    with host(*grant) as remote:
        before = (workspace / "turns").read_text().splitlines()
        prompts = ["Check section one", "Check section two", "Compare both", "Summarize"]
        for prompt in prompts:
            remote("chat", batch, "enqueue", "--request-id", str(uuid.uuid4()), "--prompt", prompt)
        first = remote("chat", batch, "queue")
        second = remote("chat", batch, "queue", "--after", first["nextAfter"])
        require(first["batchVersion"] and first["batchVersion"] == second["batchVersion"],
                "The queue changed between pages")
        submit = ["chat", batch, "send-all", "--version", first["batchVersion"],
                  "--request-id", str(uuid.uuid4())]
        for item in first["queue"] + second["queue"]:
            submit.extend(["--item", f"{item['id']}:{item['revision']}"])
        result = remote(*submit)
        require(not result["replayed"] and len(result["messageIds"]) == len(prompts),
                "The batch was not recorded exactly once")
        until(lambda: json.loads(owner("chat", "history", batch))[-1]["state"] == "completed",
              "combined prompt")
    with host(*grant) as remote:
        replay = remote(*submit)
        require(replay["replayed"] and replay["turn"] == result["turn"],
                "Retry after restart lost the original batch receipt")
        require(not remote("chat", batch, "queue")["queue"], "Batch did not consume its queue")
    delivered = (workspace / "last-prompt").read_text()
    expected = "\n\n---\n\n".join(f"Queued #{n}\n\n{p}" for n, p in enumerate(prompts, 1))
    require(expected in delivered and len((workspace / "turns").read_text().splitlines()) == len(before) + 1,
            "The provider did not receive exactly one ordered prompt")
    print("Multi-page queue review, single provider turn and retry after restart passed.")

    key = str(uuid.uuid4())
    send = ["agent", "send", batch, "--request-id", key, "--text", "Confirm delivery"]
    wait = ["agent", "wait", key, "--timeout-ms", "12000"]
    before = (workspace / "turns").read_text().splitlines()
    with host(*grant) as remote:
        accepted = remote(*send)
        require(accepted["receipt"]["delivery"] == "admitted_submitted"
                and accepted["receipt"]["requestId"] == key, "Agent send was not admitted")
        verdict = remote(*wait)
        require(verdict["status"] == "done" and verdict["outcome"] == "success"
                and verdict["turn"] == "own", "Wait did not observe the accepted turn")
    with host(*grant) as remote:
        require(remote(*send) == accepted and remote(*wait) == verdict,
                "Agent send or wait changed after restart")
    require(len((workspace / "turns").read_text().splitlines()) == len(before) + 1,
            "Retry repeated a provider turn")
    print("One-time agent send, exact wait and replay after host restart passed.")

    def plan(title):
        run_id = json.loads(owner("run", "create", "--objective", title))["id"]
        add = ["run", "task-add", run_id, "--bot", bot, "--saved", "review"]
        first_task = json.loads(owner(*add))["id"]
        json.loads(owner(*add, "--requires", first_task))
        review = json.loads(owner("run", "review", run_id, "--max-concurrent", "1"))
        require(len(review["tasks"]) == 2 and review["tasks"][1]["requires"] == [first_task],
                "Review omitted the dependent task")
        return run_id, review["version"]

    def tasks_done(run_id):
        rows = json.loads(owner("run", "tasks", run_id))
        return len(rows) == 2 and all(row["state"] == "completed" for row in rows)

    first_run, version = plan("Local review")
    local = ["run", "coordinate", first_run, "--version", version, "--max-concurrent", "1"]
    require(json.loads(owner(*local))["status"] == "completed" and tasks_done(first_run),
            "The foreground run did not complete both tasks")
    second_run, version = plan("Paired review")
    review = ["run", "--worktree", workspace]
    dispatch = [*review, "coordinate", second_run, "--spec", "Paired review",
                "--max-concurrent", "1", "--poll-interval-ms", "150"]
    with host("--share-runs", workspace, "--run-session-worker", worker_exe,
              "--coordinate-run", second_run, version, "1") as remote:
        require(not remote(*dispatch)["replayed"], "First run was already claimed")
        until(lambda: remote(*review, "coordinator-status", second_run)["coordinator"]["status"]
              == "completed", "two approved tasks")
        require(remote(*dispatch)["replayed"] and tasks_done(second_run), "Lost run receipt")
    require(len((workspace / "turns").read_text().splitlines()) == len(before) + 5,
            "Coordinator did not run each approved task once")
    print("Local and paired task review, ordered dispatch and replay passed.")

    items = ["bot", "item", "--bot", bot]
    new = json.loads(owner(*items, "add", "--title", "Confirm scope"))
    number = str(new["number"])
    review_item = json.loads(owner(*items, "set", number, "--status", "needs-you",
                                   "--expected-revision", str(new["revision"])))
    with host("--edit-bot-board", bot, "--mark-bot-items", bot, "--reassign-bot-items", bot) as remote:
        item = remote("bot", "board", "--bot", bot)["items"][0]
        require(item["uid"] == number, "Incorrect work item")
        patch = {number: {"seen": int(item["lastEventId"].removeprefix("e"))}}
        marked = remote("bot", "owner-mark", "--bot", bot, "--marks", json.dumps(patch))
        require(marked["marks"][number]["seen"] == patch[number]["seen"], "Unrecorded owner mark")
        take = ["bot", "owner-reassign", "--bot", bot, "--item", number, "--to", "owner",
                "--revision", str(review_item["revision"]), "--request-id", str(uuid.uuid4())]
        result = remote(*take)
        require(result["item"]["assignee"]["kind"] == "owner" and remote(*take) == result,
                "A replay changed the new assignee")
    returned = json.loads(owner(*items, "reassign", number, "--to", f"bot:{bot}",
                                "--request-id", str(uuid.uuid4()),
                                "--expected-revision", str(result["item"]["revision"])))
    require(returned["item"]["assignee"]["botId"] == bot, "Original bot did not regain ownership")
    print("Board visibility and owner reassignment without a new provider turn passed.")

    with host("--share-cleanup-worktree", workspace, "--share-chat-history-usage") as remote:
        require(remote("cleanup-chat-history-usage")["bytes"] > 0, "The SQLite journal was not counted")
        frames = remote("cleanup-scan-stream", "--all", "--scan-id", "cleanup")
        require(frames[0]["kind"] == "progress" and frames[-1]["kind"] == "result",
                "Missing cleanup progress or final result")
        require(remote("cleanup-cached") == frames[-1]["result"], "The completed scan was not cached")
    require(report.is_file() and len((workspace / "turns").read_text().splitlines()) == len(before) + 5,
            "A review or owner action unexpectedly ran work")
    print("Read-only cleanup, cached review and chat journal usage passed.")

    # Exercise both sides of a real pairing. Only the worker host has the bot
    # and reviewed task. The initiating host has its own private profile.
    origin = root / "origin"
    origin.mkdir(mode=0o700)
    origin_work = origin / "project"
    origin_work.mkdir(mode=0o700)
    origin_profile = origin / "profile"
    origin_env = {**env, "HOME": str(origin), "RUCA_HOME": str(origin_profile)}
    track_profile(profiles, root, origin_env, origin_work, cli)

    def initiator(program, *args):
        return cli(program, *args, config=origin_env, cwd=origin_work)

    def outgoing(*args):
        return json.loads(initiator("ruca-host", "--identity-file", origin_profile / "host.db", *args))

    def incoming(*args):
        return json.loads(cli("ruca-host", "--identity-file", profile / "host.db", *args))

    initiator("ruca", "repo", "add", "--path", origin_work, "--kind", "folder")
    thread = initiator("ruca-session", "chat", "new", "--provider", "claude", "--cwd", origin_work)
    run_id = json.loads(owner("run", "create", "--objective", "External review"))["id"]
    task_id = json.loads(owner("run", "task-add", run_id, "--bot", bot, "--saved", "review"))["id"]
    approval = json.loads(owner("run", "review", run_id, "--max-concurrent", "1"))
    count = len((workspace / "turns").read_text().splitlines())
    with host(config=origin_env, cwd=origin_work) as home_host:
        cli("ruca", "environment", "add", "home", "--pairing-file", home_host.link)
        incoming("introductions", "allow", "--bot", bot, "--environment", "home")
        incoming("mail", "allow", "--bot", bot, "--environment", "home")
        with host("--share-runs", workspace, "--run-session-worker", worker_exe,
                  "--allow-peer-worker", "home", run_id, task_id, approval["version"],
                  "--share-peer-worker-output", task_id, "--manage-peer-worker", task_id) as away:
            initiator("ruca", "environment", "add", "away", "--pairing-file", away.link)
            address = ["--bot", bot, "--conversation", thread, "--message-id", str(uuid.uuid4())]
            outgoing("mail", "ask", "--environment", "away", *address,
                     "--subject", "Scope", "--body", "Ready?")
            incoming("mail", "answer", "--environment", "home", *address,
                     "--reply-id", str(uuid.uuid4()), "--body", "Ready")
            incoming("mail", "return", "--environment", "home", *address)
            require(outgoing("mail", "pull", "--environment", "away", *address)["replayed"],
                    "Pull duplicated a reply already returned to the sender")
            require(outgoing("mail", "response", "--environment", "away", *address)["body"] == "Ready",
                    "The original reply could not be recovered")
            prefix = ["federation", "--environment", "away"]
            launch = [*prefix, "start", task_id, "--request-id", str(uuid.uuid4())]
            first = outgoing(*launch)
            until(lambda: outgoing(*prefix, "show", task_id)["state"] == "completed",
                  "the approved peer worker")
            second = outgoing(*launch)
            require(first["sessionId"] == second["sessionId"] and second["replayed"],
                    "A second worker was admitted on replay")
            require(outgoing(*prefix, "read-output", task_id)["text"] == "ok",
                    "Incorrect remote worker output")
            outgoing(*prefix, "release", task_id)
            require(outgoing(*prefix, "show", task_id)["stage"] == "released",
                    "The peer did not release the reviewed worker")
    require(len((workspace / "turns").read_text().splitlines()) == count + 1
            and not (origin_work / "turns").exists(), "Mail or replay started extra work")
    print("Two-host questions, reply acknowledgment and one approved remote dispatch passed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path, help="Directory containing the four Ruca CLI executables")
    args = parser.parse_args()
    if os.name != "posix":
        parser.error("The offline provider fixtures require a POSIX shell")
    with tempfile.TemporaryDirectory(prefix="ruca-worker-smoke-") as directory:
        verify(args.binaries.resolve(strict=True), Path(directory).resolve())
