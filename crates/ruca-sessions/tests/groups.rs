#![cfg(unix)]
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

#[path = "fixtures/program.rs"]
mod program;

struct Fixture {
    dir: TempDir,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for sub in ["bin", "a", "b", "c", "home"] {
            fs::create_dir(root.join(sub)).unwrap()
        }
        fs::write(root.join("bin/claude"),r#"#!/bin/sh
set -eu
cat > latest-input
echo run >> count
printf '%s\n' "$*" > arguments
# Keep the first worker alive while the test waits up to 90 seconds for the other.
if grep -q WAIT_FIXTURE latest-input; then touch waiting; exec sleep 120; fi
if grep -q FAIL_FIXTURE latest-input; then exit 43; fi
case "$PWD" in */a) suffix=a;; */b) suffix=b;; *) suffix=c;; esac
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"2bf93430-f394-4fc1-8769-bb49ee59e99%s","result":"public fixture reply %s"}\n' "$suffix" "$suffix"
"#).unwrap();
        program::executable(root.join("bin/claude")).unwrap();
        Self { dir }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let path = std::env::join_paths([
            self.path("bin").as_path(),
            Path::new("/usr/bin"),
            Path::new("/bin"),
        ])
        .unwrap();
        let mut c = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
        c.current_dir(self.dir.path())
            .env_clear()
            .env("HOME", self.path("home"))
            .env("PATH", path)
            .env("RUCA_HOME", self.path("home/profile"))
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null());
        c
    }
    fn ok(&self, args: &[&str]) -> String {
        check(self.cmd(args).output().unwrap())
    }
    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ok(args)).unwrap()
    }
    fn fail(&self, args: &[&str]) {
        assert!(
            !self.cmd(args).output().unwrap().status.success(),
            "{args:?}"
        )
    }
    fn bot(&self, name: &str) -> String {
        self.ok(&[
            "bot",
            "register",
            "--name",
            name,
            "--purpose",
            "Synthetic group fixture.",
            "--cwd",
            name,
            "--provider",
            "claude",
        ])
    }
}
fn check(o: Output) -> String {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap().trim().to_owned()
}
fn key() -> String {
    Uuid::new_v4().to_string()
}

#[test]
fn owner_directed_group_threads_scope_history_and_retry_native_turns() {
    let f = Fixture::new();
    let a = f.bot("a");
    let b = f.bot("b");
    let c = f.bot("c");
    let registered = f.json(&[
        "bot", "group", "create", "--name", "Review", "--bot", &a, "--bot", &b,
    ]);
    let g = registered["id"].as_str().unwrap();
    assert_eq!(registered["revision"], 1);
    let another = f.json(&["bot", "group", "create", "--name", "Other", "--bot", &c]);
    let foreign = another["id"].as_str().unwrap();
    let thread = f.ok(&["bot", "group", "new-thread", g, "--title", "Independent"]);
    f.fail(&["bot", "group", "read", g, "--thread", foreign]);
    let req = key();
    let args = [
        "bot",
        "group",
        "send",
        g,
        "--revision",
        "1",
        "--to",
        &a,
        "--request-id",
        &req,
        "--text",
        "First public question",
        "--wait",
    ];
    let p = f.cmd(&args).spawn().unwrap();
    let answered = f.json(&args);
    let retry: Value = serde_json::from_str(&check(p.wait_with_output().unwrap())).unwrap();
    assert_eq!(answered, retry);
    let a_chat = answered["replies"][0]["chat"].as_str().unwrap();
    assert_eq!(answered["replies"][0]["answer"], "public fixture reply a");
    assert_eq!(fs::read_to_string(f.path("a/count")).unwrap(), "run\n");
    assert!(!f.path("b/count").exists());
    f.fail(&["chat", "send", a_chat, "--prompt", "bypass"]);
    f.fail(&[
        "bot",
        "group",
        "send",
        g,
        "--revision",
        "1",
        "--to",
        &c,
        "--request-id",
        &key(),
        "--text",
        "foreign",
        "--wait",
    ]);
    f.fail(&[
        "bot",
        "group",
        "send",
        g,
        "--revision",
        "1",
        "--all",
        "--request-id",
        &req,
        "--text",
        "different",
    ]);
    let seq = answered["sequence"].to_string();
    let post = f.json(&[
        "bot",
        "group",
        "send",
        g,
        "--revision",
        "1",
        "--to",
        &b,
        "--reply-to",
        &seq,
        "--request-id",
        &key(),
        "--text",
        "Owner asks for review",
        "--wait",
    ]);
    assert_eq!(post["replies"][0]["answer"], "public fixture reply b");
    let input = fs::read_to_string(f.path("b/latest-input")).unwrap();
    assert!(input.contains("public fixture reply a") && input.contains("Owner asks for review"));
    let follow = f.json(&[
        "bot",
        "group",
        "send",
        g,
        "--revision",
        "1",
        "--to",
        &a,
        "--request-id",
        &key(),
        "--text",
        "Continue local room",
        "--wait",
    ]);
    assert_eq!(follow["replies"][0]["chat"], a_chat);
    assert!(
        fs::read_to_string(f.path("a/arguments"))
            .unwrap()
            .contains("--resume")
    );
    f.fail(&[
        "bot",
        "group",
        "send",
        g,
        "--thread",
        &thread,
        "--revision",
        "1",
        "--all",
        "--request-id",
        &key(),
        "--text",
        "foreign quote",
        "--reply-to",
        &seq,
    ]);
    let separate = f.json(&[
        "bot",
        "group",
        "send",
        g,
        "--thread",
        &thread,
        "--revision",
        "1",
        "--all",
        "--request-id",
        &key(),
        "--text",
        "A new thread",
        "--wait",
    ]);
    assert_eq!(separate["replies"].as_array().unwrap().len(), 2);
    assert!(
        !fs::read_to_string(f.path("a/arguments"))
            .unwrap()
            .contains("--resume")
    );
    assert!(
        !fs::read_to_string(f.path("b/latest-input"))
            .unwrap()
            .contains("public fixture reply a")
    );
    let retained = f.json(&["bot", "group", "read", g]);
    assert_eq!(retained.as_array().unwrap().len(), 3);
    assert_eq!(
        f.json(&["bot", "group", "read", g, "--thread", &thread])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    f.json(&["bot", "group", "update", g, "--revision", "1", "--bot", &b]);
    f.fail(&[
        "bot",
        "group",
        "send",
        g,
        "--revision",
        "1",
        "--all",
        "--request-id",
        &key(),
        "--text",
        "stale",
    ]);
    f.fail(&[
        "bot",
        "group",
        "send",
        g,
        "--revision",
        "2",
        "--to",
        &a,
        "--request-id",
        &key(),
        "--text",
        "removed",
    ]);
    f.json(&[
        "bot",
        "group",
        "update",
        g,
        "--revision",
        "2",
        "--bot",
        &a,
        "--bot",
        &b,
    ]);
    let fresh = f.json(&[
        "bot",
        "group",
        "send",
        g,
        "--revision",
        "3",
        "--to",
        &a,
        "--request-id",
        &key(),
        "--text",
        "Rejoined",
        "--wait",
    ]);
    assert_ne!(fresh["replies"][0]["chat"], a_chat);
    assert!(
        !fs::read_to_string(f.path("a/arguments"))
            .unwrap()
            .contains("--resume")
    );
    let note = f.json(&[
        "bot",
        "group",
        "send",
        g,
        "--revision",
        "3",
        "--note",
        "--request-id",
        &key(),
        "--text",
        "owner note",
    ]);
    assert!(note["replies"].as_array().unwrap().is_empty());
}

#[test]
fn group_stop_targets_only_the_turn_for_the_named_post() {
    let f = Fixture::new();
    let a = f.bot("a");
    let b = f.bot("b");
    let g = f.json(&[
        "bot", "group", "create", "--name", "Stop", "--bot", &a, "--bot", &b,
    ]);
    let g = g["id"].as_str().unwrap();
    let post = f.json(&[
        "bot",
        "group",
        "send",
        g,
        "--revision",
        "1",
        "--to",
        &b,
        "--request-id",
        &key(),
        "--text",
        "WAIT_FIXTURE",
    ]);
    let seq = post["sequence"].to_string();
    let deadline = Instant::now() + Duration::from_secs(90);
    while !f.path("b/waiting").exists() {
        assert!(Instant::now() < deadline, "the test agent did not start");
        std::thread::sleep(Duration::from_millis(20))
    }
    f.fail(&["bot", "group", "update", g, "--revision", "1", "--bot", &a]);
    f.fail(&["bot", "group", "stop", g, "--post", &seq, "--bot", &a]);
    assert_eq!(
        f.ok(&["bot", "group", "stop", g, "--post", &seq, "--bot", &b]),
        "1"
    );
    let history = f.json(&["bot", "group", "read", g]);
    let state = history[0]["replies"][0]["state"].as_str().unwrap();
    assert!(!matches!(state, "queued" | "running" | "completed"));
    f.json(&["bot", "group", "update", g, "--revision", "1", "--bot", &a]);
}

#[test]
fn item_links_are_scoped_resolve_real_states_and_snoozes_expire_without_a_worker() {
    let f = Fixture::new();
    let a = f.bot("a");
    let b = f.bot("b");
    let item = f.json(&["bot", "item", "--bot", &a, "add", "--title", "Track work"]);
    let n = item["number"].to_string();
    let task = f.json(&["bot", "run", &a, "--prompt", "Track this run", "--wait"]);
    let foreign = f.json(&["bot", "run", &b, "--prompt", "Other", "--wait"]);
    f.ok(&[
        "bot",
        "save-prompt",
        &a,
        "--name",
        "test",
        "--prompt",
        "Fixture",
    ]);
    let schedule = f.ok(&[
        "bot",
        "schedule",
        &a,
        "--saved",
        "test",
        "--every-seconds",
        "60",
        "--disabled",
    ]);
    fs::write(f.path("a/todo.md"), "fixture").unwrap();
    for (kind, reference) in [
        ("task", task["chat"].as_str().unwrap()),
        ("schedule", &schedule),
        ("file", "todo.md"),
        ("url", "https://example.invalid/review"),
    ] {
        f.json(&["bot", "item", "--bot", &a, "link", &n, kind, reference]);
    }
    f.fail(&[
        "bot",
        "item",
        "--bot",
        &a,
        "link",
        &n,
        "task",
        foreign["chat"].as_str().unwrap(),
    ]);
    f.fail(&["bot", "item", "--bot", &a, "link", &n, "file", "../b/count"]);
    f.fail(&[
        "bot",
        "item",
        "--bot",
        &a,
        "link",
        &n,
        "url",
        "https://user:fake@example.invalid",
    ]);
    let detail = f.json(&["bot", "item", "--bot", &a, "show", &n]);
    let links = detail["links"].as_array().unwrap();
    assert!(
        links
            .iter()
            .any(|l| l["kind"] == "task" && l["state"] == "completed")
    );
    assert!(
        links
            .iter()
            .any(|l| l["kind"] == "schedule" && l["state"] == "disabled")
    );
    let revision = detail["item"]["revision"].to_string();
    let future = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 1200)
        .to_string();
    f.fail(&[
        "bot",
        "item",
        "--bot",
        &a,
        "snooze",
        &n,
        "--until-ms",
        &future,
        "--expected-revision",
        "1",
    ]);
    f.json(&[
        "bot",
        "item",
        "--bot",
        &a,
        "snooze",
        &n,
        "--until-ms",
        &future,
        "--expected-revision",
        &revision,
    ]);
    assert!(
        f.json(&["bot", "item", "--bot", &a, "list"])["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        f.json(&["bot", "item", "--bot", &a, "list", "--all"])["items"][0]["status"],
        "planned"
    );
    std::thread::sleep(Duration::from_millis(1250));
    assert_eq!(
        f.json(&["bot", "item", "--bot", &a, "list"])["items"][0]["number"],
        item["number"]
    );
}

#[test]
fn owner_gate_runs_one_reviewed_choice_only_after_approval() {
    let f = Fixture::new();
    let a = f.bot("a");
    let b = f.bot("b");
    f.ok(&[
        "bot",
        "save-prompt",
        &a,
        "--name",
        "draft",
        "--prompt",
        "Saved draft task.",
    ]);
    f.ok(&[
        "bot",
        "save-prompt",
        &a,
        "--name",
        "check",
        "--prompt",
        "Saved verification task.",
    ]);
    let parent = f.json(&["bot", "run", &a, "--prompt", "Parent task", "--wait"]);
    let parent = parent["chat"].as_str().unwrap();
    let gate = key();
    let create = [
        "bot",
        "gate",
        "--bot",
        &a,
        "create",
        "--request-id",
        &gate,
        "--question",
        "OWNER_QUESTION_DATA",
        "--parent",
        parent,
        "--saved",
        "check",
        "--saved",
        "draft",
    ];
    let opened = f.json(&create);
    assert_eq!(opened["status"], "pending");
    assert_eq!(opened["saved_prompts"]["draft"], "Saved draft task.");
    assert_eq!(opened, f.json(&create));
    assert_eq!(fs::read_to_string(f.path("a/count")).unwrap(), "run\n");
    assert_eq!(
        f.json(&["bot", "gate", "--bot", &a, "list", "--status", "pending"])[0]["id"],
        gate
    );
    f.fail(&[
        "bot", "gate", "--bot", &b, "resolve", &gate, "--saved", "draft",
    ]);
    f.fail(&[
        "bot",
        "gate",
        "--bot",
        &a,
        "resolve",
        &gate,
        "--saved",
        "arbitrary",
    ]);
    let args = [
        "bot", "gate", "--bot", &a, "resolve", &gate, "--saved", "draft", "--wait",
    ];
    let child = f.cmd(&args).spawn().unwrap();
    let approved = f.json(&args);
    let again: Value = serde_json::from_str(&check(child.wait_with_output().unwrap())).unwrap();
    assert_eq!(approved, again);
    assert_eq!(approved["status"], "resolved");
    assert_eq!(approved["state"], "completed");
    assert_eq!(approved["answer"], "public fixture reply a");
    assert_eq!(approved["parent"], parent);
    assert_eq!(fs::read_to_string(f.path("a/count")).unwrap(), "run\nrun\n");
    let prompt = fs::read_to_string(f.path("a/latest-input")).unwrap();
    assert!(
        prompt.contains("Saved draft task.")
            && !prompt.contains("OWNER_QUESTION_DATA")
            && !prompt.contains("Parent task")
    );
    let work = f.json(&["bot", "work", &a]);
    assert!(
        work.as_array()
            .unwrap()
            .iter()
            .any(|w| w["chat"] == approved["chat"])
    );
    f.fail(&["bot", "gate", "--bot", &a, "resolve", &gate, "--reject"]);
    let another = key();
    f.json(&[
        "bot",
        "gate",
        "--bot",
        &a,
        "create",
        "--request-id",
        &another,
        "--question",
        "Deploy or not?",
        "--saved",
        "draft",
    ]);
    f.ok(&[
        "bot",
        "save-prompt",
        &a,
        "--name",
        "draft",
        "--prompt",
        "Changed after review.",
    ]);
    f.fail(&[
        "bot", "gate", "--bot", &a, "resolve", &another, "--saved", "draft",
    ]);
    let held = f.json(&["bot", "gate", "--bot", &a, "show", &another]);
    assert_eq!(held["status"], "pending");
    assert_eq!(held["saved_prompts"]["draft"], "Saved draft task.");
    let rejected = f.json(&["bot", "gate", "--bot", &a, "resolve", &another, "--reject"]);
    assert_eq!(rejected["status"], "rejected");
    assert_eq!(
        f.json(&["bot", "gate", "--bot", &a, "resolve", &another, "--reject"]),
        rejected
    );
    let expire = key();
    let future = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 500)
        .to_string();
    f.json(&[
        "bot",
        "gate",
        "--bot",
        &a,
        "create",
        "--request-id",
        &expire,
        "--question",
        "Time limited",
        "--saved",
        "draft",
        "--expires-at-ms",
        &future,
    ]);
    std::thread::sleep(Duration::from_millis(550));
    assert_eq!(
        f.json(&["bot", "gate", "--bot", &a, "list", "--status", "timeout"])[0]["id"],
        expire
    );
    let late = [
        "bot", "gate", "--bot", &a, "resolve", &expire, "--saved", "draft",
    ];
    let late = f.cmd(&late).output().unwrap();
    assert!(!late.status.success());
    assert!(String::from_utf8_lossy(&late.stderr).contains("Create a new gate"));
    assert_eq!(fs::read_to_string(f.path("a/count")).unwrap(), "run\nrun\n");
}

#[test]
fn workspace_runs_isolate_current_workers_predecessors_and_stop() {
    let f = Fixture::new();
    let a = f.bot("a");
    let b = f.bot("b");
    for name in ["first", "next", "wait"] {
        f.ok(&[
            "bot",
            "save-prompt",
            &a,
            "--name",
            name,
            "--prompt",
            if name == "wait" { "WAIT_FIXTURE" } else { name },
        ]);
    }
    let run = key();
    let other = key();
    let out = f.json(&[
        "run",
        "--cwd",
        "a",
        "create",
        "--objective",
        "Local review",
        "--id",
        &run,
    ]);
    assert_eq!(out["selected"], true);
    assert!(f.json(&["run", "--cwd", "b", "current"]).is_null());
    f.json(&[
        "run",
        "--cwd",
        "a",
        "create",
        "--objective",
        "Independent",
        "--id",
        &other,
    ]);
    assert_eq!(f.json(&["run", "--cwd", "a", "current"])["id"], other);
    f.json(&["run", "--cwd", "a", "use", &run]);
    assert_eq!(f.json(&["run", "--cwd", "a", "current"])["id"], run);
    f.fail(&["run", "--cwd", "b", "show", &run]);
    f.fail(&[
        "run", "--cwd", "a", "task-add", &run, "--bot", &b, "--saved", "first",
    ]);
    let t1 = key();
    let t2 = key();
    let t3 = key();
    let task1 = [
        "run", "--cwd", "a", "task-add", &run, "--id", &t1, "--bot", &a, "--saved", "first",
    ];
    assert_eq!(f.json(&task1)["state"], "ready");
    assert_eq!(f.json(&task1)["id"], t1);
    let task2 = f.json(&[
        "run",
        "--cwd",
        "a",
        "task-add",
        &run,
        "--id",
        &t2,
        "--bot",
        &a,
        "--saved",
        "next",
        "--requires",
        &t1,
        "--parent",
        &t1,
    ]);
    assert_eq!(task2["state"], "pending");
    f.fail(&[
        "run",
        "--cwd",
        "a",
        "task-add",
        &other,
        "--bot",
        &a,
        "--saved",
        "next",
        "--requires",
        &t1,
    ]);
    f.fail(&["run", "--cwd", "a", "start", &run, &t2]);
    f.fail(&["run", "--cwd", "a", "start", &other, &t1]);
    let start = ["run", "--cwd", "a", "start", &run, &t1, "--wait"];
    let child = f.cmd(&start).spawn().unwrap();
    let w = f.json(&start);
    let retry: Value = serde_json::from_str(&check(child.wait_with_output().unwrap())).unwrap();
    assert_eq!(w, retry);
    assert_eq!(w["task"]["state"], "completed");
    assert_eq!(w["answer"], "public fixture reply a");
    assert_eq!(fs::read_to_string(f.path("a/count")).unwrap(), "run\n");
    f.fail(&[
        "chat",
        "send",
        w["task"]["chat"].as_str().unwrap(),
        "--prompt",
        "bypass",
    ]);
    assert_eq!(
        f.json(&["run", "--cwd", "a", "tasks", "current"])[0]["state"],
        "ready"
    );
    f.ok(&[
        "bot",
        "save-prompt",
        &a,
        "--name",
        "next",
        "--prompt",
        "replacement",
    ]);
    f.fail(&["run", "--cwd", "a", "start", &run, &t2]);
    f.json(&[
        "run", "--cwd", "a", "task-add", &run, "--id", &t3, "--bot", &a, "--saved", "wait",
    ]);
    f.json(&["run", "--cwd", "a", "start", &run, &t3]);
    let deadline = Instant::now() + Duration::from_secs(90);
    while !f.path("a/waiting").exists() {
        assert!(Instant::now() < deadline, "the test agent did not start");
        std::thread::sleep(Duration::from_millis(20))
    }
    let stopped = f.json(&["run", "--cwd", "a", "stop", &run]);
    assert_eq!(stopped["state"], "stopped");
    assert_eq!(stopped, f.json(&["run", "--cwd", "a", "stop", &run]));
    assert!(f.json(&["run", "--cwd", "a", "current"]).is_null());
    f.fail(&["run", "--cwd", "a", "use", &run]);
    let history = f.json(&["run", "--cwd", "a", "workers", &run]);
    assert_eq!(history.as_array().unwrap().len(), 2);
    assert_eq!(history[0]["id"], t3);
    assert_eq!(history[0]["state"], "failed");
    f.fail(&[
        "run", "--cwd", "a", "task-add", &run, "--bot", &a, "--saved", "first",
    ]);
    assert_eq!(
        f.json(&["run", "--cwd", "a", "show", &other])["state"],
        "active"
    );
}

#[test]
fn one_worker_is_stopped_from_the_dock_and_the_others_go_on() {
    let f = Fixture::new();
    // Workers of one bot would write to the same files.
    let bots = [f.bot("a"), f.bot("b")];
    let store = ruca_sessions::Store::at(&f.path("home/profile")).unwrap();
    let chats = store.chats().unwrap();
    let provider = ruca_sessions::chat::Provider::Claude;
    let chat = chats.create(&f.path("a"), provider).unwrap();
    let mut started = vec![];
    for (cwd, bot) in ["a", "b"].iter().zip(&bots) {
        let prompt = "WAIT_FIXTURE";
        f.ok(&[
            "bot",
            "save-prompt",
            bot,
            "--name",
            "wait",
            "--prompt",
            prompt,
        ]);
        let runs = chats.runs(&f.path(cwd)).unwrap();
        let run = Uuid::new_v4();
        runs.create_in(Some(chat), run, "Ship").unwrap();
        let (run, task) = (run.to_string(), key());
        let cli = |args: &[&str]| f.json(&[&["run", "--cwd", cwd], args].concat());
        cli(&[
            "task-add", &run, "--id", &task, "--bot", bot, "--saved", "wait",
        ]);
        cli(&["start", &run, &task]);
        started.push((*cwd, run, task));
    }
    let deadline = Instant::now() + Duration::from_secs(90);
    while !(f.path("a/waiting").exists() && f.path("b/waiting").exists()) {
        assert!(Instant::now() < deadline, "the test agent did not start");
        std::thread::sleep(Duration::from_millis(20))
    }
    let (cwd, run, task) = &started[0];
    let listed = chats.dock(chat).unwrap().workers;
    let worker = listed.iter().find(|worker| worker.call.1 == *task).unwrap();
    assert!(chats.stop_run_worker(chat, &worker.call).unwrap());

    // What the agent that coordinates the run reads, as of any other end.
    let told = f.json(&["run", "--cwd", cwd, "worker", run, task]);
    assert_eq!(told["task"]["state"], "failed");
    assert_eq!(told["task"]["worker_state"], "stopped");
    assert_eq!(told["error"], "Session stopped by owner");
    f.fail(&["run", "--cwd", cwd, "start", run, task, "--wait"]);

    let left = chats.dock(chat).unwrap().workers;
    let (cwd, run, task) = &started[1];
    assert!(left.len() == 1 && left[0].call.1 == *task && left[0].failed.is_none());
    let other = f.json(&["run", "--cwd", cwd, "worker", run, task]);
    assert_eq!(other["task"]["worker_state"], "running");
    f.json(&["run", "--cwd", cwd, "stop", run]);
}

#[test]
fn owner_group_positions_are_stable_and_deleting_an_empty_group_never_removes_its_bot() {
    let f = Fixture::new();
    let bot = f.bot("a");
    let create = |name: &str| {
        f.json(&["bot", "group", "create", "--name", name, "--bot", &bot])["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = create("First");
    let second = create("Second");
    let pinned = f.json(&[
        "bot",
        "group",
        "reorder",
        &second,
        "--revision",
        "1",
        "--sidebar-order",
        "7",
    ]);
    assert_eq!(pinned["sidebarOrder"], 7);
    assert_eq!(pinned["revision"], 2);
    f.fail(&[
        "bot",
        "group",
        "reorder",
        &second,
        "--revision",
        "1",
        "--sidebar-order",
        "0",
    ]);
    assert_eq!(
        f.json(&["bot", "group", "list", "--limit", "1"])[0]["id"],
        second
    );
    assert_eq!(
        f.json(&["bot", "group", "list", "--after", &second])[0]["id"],
        first
    );
    f.fail(&["bot", "group", "delete-empty", &second, "--revision", "1"]);
    let deleted = f.json(&["bot", "group", "delete-empty", &second, "--revision", "2"]);
    assert_eq!(deleted["deleted"], second);
    assert_eq!(
        f.json(&["bot", "group", "delete-empty", &second, "--revision", "2"]),
        deleted
    );
    assert_eq!(f.json(&["bot", "group", "show", &first])["members"][0], bot);
    f.fail(&["bot", "group", "show", &second]);
}

#[test]
fn a_paused_member_says_so_and_the_others_answer_with_their_own_settings() {
    let f = Fixture::new();
    let (a, b) = (f.bot("a"), f.bot("b"));
    let group = f.json(&[
        "bot", "group", "create", "--name", "Review", "--bot", &a, "--bot", &b,
    ]);
    let (a, b): (Uuid, Uuid) = (a.parse().unwrap(), b.parse().unwrap());
    let store = ruca_sessions::Store::at(&f.path("home/profile")).unwrap();
    let chats = store.chats().unwrap();
    chats.pause_bot(a, true).unwrap();
    let settings = ruca_sessions::chat::bots::settings::Settings {
        model: Some("opus".into()),
        permission: Some("ask".into()),
        ..Default::default()
    };
    chats.set_bot_settings(b, &settings).unwrap();
    let g = group["id"].as_str().unwrap();
    let post = f.json(&[
        "bot",
        "group",
        "send",
        g,
        "--revision",
        "1",
        "--text",
        "Who is here?",
        "--all",
        "--request-id",
        &key(),
    ]);
    let reply = |bot: Uuid| {
        let replies = post["replies"].as_array().unwrap();
        let reply = replies.iter().find(|r| r["bot"] == bot.to_string());
        reply.unwrap()["chat"].as_str().unwrap().parse().unwrap()
    };
    let turn = |bot| chats.history(reply(bot), None, 1).unwrap().remove(0);
    let paused = turn(a);
    assert_eq!(paused.state, "failed");
    assert!(paused.finished_ms.is_some());
    assert_eq!(
        paused.error.unwrap(),
        "This bot is paused or unavailable. No other bot was substituted."
    );
    let end = Instant::now() + Duration::from_secs(90);
    while turn(b).state != "completed" {
        assert!(Instant::now() < end, "{:?}", turn(b));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!f.path("a/count").exists());
    let arguments = fs::read_to_string(f.path("b/arguments")).unwrap();
    assert!(arguments.contains("--model opus"), "{arguments}");
    assert!(
        arguments.contains("--permission-mode default"),
        "{arguments}"
    );
}

#[test]
fn a_run_stops_when_its_folder_is_gone_and_explains_one_that_was_replaced() {
    let f = Fixture::new();
    let bot = f.bot("a");
    let wait = "WAIT_FIXTURE";
    f.ok(&["bot", "save-prompt", &bot, "--name", wait, "--prompt", wait]);
    let cli = |args: &[&str]| f.cmd(&[&["run", "--cwd", "a"], args].concat());
    let start = || {
        let (run, task) = (key(), key());
        for args in [
            &["create", "--objective", wait, "--id", &run][..],
            &[
                "task-add", &run, "--bot", &bot, "--saved", wait, "--id", &task,
            ],
        ] {
            check(cli(args).output().unwrap());
        }
        let started = check(cli(&["start", &run, &task]).output().unwrap());
        let worker: Value = serde_json::from_str(&started).unwrap();
        (run, worker)
    };
    let ((first, stopped), (second, other)) = (start(), start());
    let end = Instant::now() + Duration::from_secs(90);
    while fs::read_to_string(f.path("a/count")).unwrap_or_default() != "run\nrun\n" {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(20));
    }
    let store = ruca_sessions::Store::at(&f.path("home/profile")).unwrap();
    let asked = |worker: &Value| {
        let id = worker["session"].as_str().unwrap().parse().unwrap();
        store.open(id).unwrap().stop_requested().unwrap()
    };

    fs::rename(f.path("a"), f.path("moved")).unwrap();
    let run: Value =
        serde_json::from_str(&check(cli(&["stop", &first]).output().unwrap())).unwrap();
    assert_eq!(run["state"], "stopped");
    assert!(asked(&stopped) && !asked(&other));

    fs::create_dir(f.path("a")).unwrap();
    let refused = cli(&["stop", &second]).output().unwrap();
    let message = String::from_utf8_lossy(&refused.stderr);
    let chat = other["task"]["chat"].as_str().unwrap();
    assert!(!refused.status.success());
    assert!(
        message.contains(&format!("ruca-session chat cancel {chat}`")),
        "{message}"
    );
    assert!(!asked(&other));
    f.ok(&["chat", "cancel", chat]);
    while !cli(&["stop", &second]).output().unwrap().status.success() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_closed_standard_output_ends_a_command_without_a_message() {
    let f = Fixture::new();
    let id = f.ok(&["start", "--cwd", "a", "--", "/bin/echo", "printed"]);
    let end = Instant::now() + Duration::from_secs(90);
    while !f.ok(&["read", &id]).contains("printed") {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(20));
    }
    for args in [
        &["list"][..],
        &["read", &id],
        &["read", &id, "--raw"],
        &["bot", "list"],
        &["run", "--cwd", "a", "list"],
    ] {
        let run = || {
            let (reader, writer) = std::io::pipe().unwrap();
            drop(reader);
            f.cmd(args).stdout(writer).output().unwrap()
        };
        let mut out = run();
        // A program that another test starts at this moment can hold the reader as well.
        for _ in 0..3 {
            if out.status.success() {
                out = run();
            }
        }
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{args:?}");
        assert_eq!(out.status.code(), Some(141), "{args:?}");
    }
}

#[test]
fn coordinate_exits_with_an_error_unless_the_run_completed() {
    let f = Fixture::new();
    let bot = f.bot("a");
    for (name, completes) in [("fine", true), ("FAIL_FIXTURE", false)] {
        f.ok(&["bot", "save-prompt", &bot, "--name", name, "--prompt", name]);
        let run = key();
        let cli = |args: &[&str]| f.json(&[&["run", "--cwd", "a"], args].concat());
        cli(&["create", "--objective", name, "--id", &run]);
        cli(&["task-add", &run, "--bot", &bot, "--saved", name]);
        let review = cli(&["review", &run]);
        let version = review["version"].as_str().unwrap();
        // The second call only reads the finished run.
        for _ in 0..2 {
            let args = [
                "run",
                "--cwd",
                "a",
                "coordinate",
                &run,
                "--version",
                version,
            ];
            let out = f.cmd(&args).output().unwrap();
            let status: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(
                status["status"],
                if completes { "completed" } else { "failed" }
            );
            assert_eq!(out.status.success(), completes, "{status}");
        }
    }
}

#[test]
fn each_bot_of_a_room_may_read_its_own_copy_of_a_file_and_no_other() {
    use ruca_sessions::chat::{
        bots::settings::Settings,
        files,
        groups::{Audience, Message},
    };
    // The store looks for the agent on PATH, which a test cannot set for its own process.
    let Some(root) = std::env::var_os("RUCA_GROUP_FILES_TEST").map(PathBuf::from) else {
        let f = Fixture::new();
        let name = "each_bot_of_a_room_may_read_its_own_copy_of_a_file_and_no_other";
        let path = f.cmd(&[]);
        let path = path.get_envs().find(|(name, _)| *name == "PATH").unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env("PATH", path.1.unwrap())
            .env("HOME", f.path("home"))
            .env("RUCA_HOME", f.path("home/profile"))
            .env(
                "RUCA_GROUP_FILES_TEST",
                f.dir.path().canonicalize().unwrap(),
            )
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success(), "{text}");
        return;
    };
    let store = ruca_sessions::Store::at(&root.join("home/profile")).unwrap();
    let chats = store.chats().unwrap();
    let bots = ["a", "b"].map(|name| {
        let role = ruca_sessions::chat::bots::Role {
            name: name.into(),
            purpose: "Synthetic group fixture.".into(),
            watches: None,
            does: None,
            reports: None,
        };
        let provider = ruca_sessions::chat::Provider::Claude;
        chats
            .register_bot(&root.join(name), provider, role)
            .unwrap()
    });
    // One that would have to ask for anything else gets to its file as well.
    let strict = Settings {
        permission: Some("ask".into()),
        ..Default::default()
    };
    chats.set_bot_settings(bots[1], &strict).unwrap();
    let group = chats.create_group("Review", &bots).unwrap().id;
    let message = Message {
        group: group.parse().unwrap(),
        room: None,
        revision: 1,
        request: Uuid::new_v4(),
        text: "Read it".into(),
        audience: Audience::All,
        reply_to: None,
    };
    let bytes: std::sync::Arc<[u8]> = b"PK\x03\x04\0\xff"[..].into();
    let file = [("my book.xlsx".to_owned(), bytes.clone())];
    let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    let post = chats
        .post_group_with_files(message, &[], &file, worker)
        .unwrap();
    let mut folders = vec![];
    for (bot, name) in bots.iter().zip(["a", "b"]) {
        let reply = post.replies.iter().find(|r| r.bot == bot.to_string());
        let chat: Uuid = reply.unwrap().chat.parse().unwrap();
        let end = Instant::now() + Duration::from_secs(90);
        while chats.history(chat, None, 1).unwrap()[0].state != "completed" {
            assert!(Instant::now() < end, "{name}");
            std::thread::sleep(Duration::from_millis(20));
        }
        let input = fs::read_to_string(root.join(name).join("latest-input")).unwrap();
        let (_, files) = files::split(input.trim_end());
        assert_eq!(fs::read(&files[0].path).unwrap(), *bytes);
        let folder = root.join("home/profile/sessions/chat-files");
        let folder = folder.join(chat.to_string());
        assert!(Path::new(&files[0].path).starts_with(&folder));
        folders.push((name, folder));
    }
    for (name, own) in &folders {
        let arguments = fs::read_to_string(root.join(name).join("arguments")).unwrap();
        for (_, folder) in &folders {
            let allowed = arguments.contains(&format!("Read(/{}/**)", folder.display()));
            assert_eq!(allowed, folder == own, "{arguments}");
        }
        let asks = arguments.contains("--permission-mode default");
        assert_eq!(asks, *name == "b", "{arguments}");
    }
}
