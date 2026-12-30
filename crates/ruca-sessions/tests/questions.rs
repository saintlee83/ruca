//! Exercise the one-turn CLI and its real duplex pipes against a local fixture.
#![cfg(unix)]

use ruca_sessions::{
    Store, Uuid,
    chat::{Chats, Provider, context_usage::ContextUsage, decided, questions::Offer},
};
use serde_json::Value;
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[path = "fixtures/program.rs"]
mod program;

struct Fixture {
    chats: Chats,
    chat: Uuid,
    work: PathBuf,
    profile: PathBuf,
    temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let profile = temp.path().join("profile");
        let work = temp.path().join("work");
        let bin = temp.path().join("bin");
        fs::create_dir(&work)?;
        fs::create_dir(&bin)?;
        let file = bin.join("claude");
        fs::write(&file, include_bytes!("fixtures/question-provider.py"))?;
        program::executable(file)?;
        let chats = Store::at(&profile)?.chats()?;
        let chat = chats.create(&work, Provider::Claude)?;
        Ok(Self {
            chats,
            chat,
            work,
            profile,
            temp,
        })
    }
    fn cli(&self, args: &[&str]) -> io::Result<String> {
        let path = std::env::join_paths([
            self.temp.path().join("bin").as_path(),
            Path::new("/usr/bin"),
            Path::new("/bin"),
        ])
        .unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .env("RUCA_HOME", &self.profile)
            .env("HOME", self.temp.path())
            .env("PATH", path)
            .current_dir(&self.work)
            .arg("chat")
            .args(args)
            .output()?;
        assert!(result.status.success(), "{args:?} {result:?}");
        Ok(String::from_utf8(result.stdout).unwrap())
    }
    fn send(&self, mode: &str) -> io::Result<()> {
        self.cli(&[
            "send",
            &self.chat.to_string(),
            "--interactive-questions",
            "--prompt",
            mode,
        ])?;
        Ok(())
    }
    fn offer(&self, mode: &str) -> io::Result<Offer> {
        self.send(mode)?;
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(offer) = self.chats.pending_questions(self.chat)?.pop() {
                return Ok(offer);
            }
            let turn = self.chats.history(self.chat, None, 1)?.pop().unwrap();
            assert!(
                Instant::now() < until && matches!(turn.state.as_str(), "queued" | "running"),
                "missing {mode} card: {turn:?}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
    fn settled(&self) -> io::Result<ruca_sessions::chat::Turn> {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let t = self.chats.history(self.chat, None, 1)?.pop().unwrap();
            if !matches!(t.state.as_str(), "queued" | "running") {
                return Ok(t);
            }
            assert!(Instant::now() < until, "fixture did not finish: {t:?}");
            thread::sleep(Duration::from_millis(25));
        }
    }
    fn choices(&self) -> Vec<Value> {
        fs::read_to_string(self.work.join("choices.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

#[test]
fn questions_require_a_current_offered_choice_and_one_matching_provider_result() -> io::Result<()> {
    let f = Fixture::new()?;
    let q = f.offer("single")?;
    let list = f.cli(&["questions", &f.chat.to_string()])?;
    assert!(list.contains("한국어"));
    assert_eq!(f.chats.mcp_servers(f.chat)?.unwrap()[0].tools, Some(1));
    assert!(!list.contains("provider-private-sentinel") && !list.contains("toolu_123"));
    assert!(f.chats.pending_approvals(f.chat)?.is_empty());
    let request = Uuid::new_v4();
    let other = f.chats.create(&f.work, Provider::Claude)?;
    for (chat, turn, item, rev, option) in [
        (other, q.turn_id, q.item_id, 1, "q1:choice-2"),
        (f.chat, Uuid::new_v4(), q.item_id, 1, "q1:choice-2"),
        (f.chat, q.turn_id, Uuid::new_v4(), 1, "q1:choice-2"),
        (f.chat, q.turn_id, q.item_id, 2, "q1:choice-2"),
        (f.chat, q.turn_id, q.item_id, 1, "q1:choice-3"),
        (f.chat, q.turn_id, q.item_id, 1, "allow_always"),
    ] {
        assert!(
            f.chats
                .respond_to_question(chat, turn, item, rev, option, request)
                .is_err()
        );
    }
    assert!(f.choices().is_empty());
    let result: Value = serde_json::from_str(&f.cli(&[
        "respond-to-question",
        &f.chat.to_string(),
        "--turn-id",
        &q.turn_id.to_string(),
        "--item-id",
        &q.item_id.to_string(),
        "--expected-revision",
        "1",
        "--option-id",
        "q1:choice-2",
        "--request-id",
        &request.to_string(),
    ])?)?;
    assert_eq!(result["status"], "confirmed");
    assert_eq!(result["replayed"], false);
    assert_eq!(result["revision"], 2);
    let done = f.settled()?;
    assert_eq!(done.state, "completed", "{done:?}");
    assert_eq!(done.answer, "provider reply");
    let context = |used| {
        let window = 200_000;
        Some(ContextUsage { used, window })
    };
    assert_eq!(f.chats.context_usage(f.chat)?, context(5102));
    let again = Store::at(&f.profile)?.chats()?;
    let choose =
        |option, id| again.respond_to_question(f.chat, q.turn_id, q.item_id, 1, option, id);
    assert!(choose("q1:choice-2", request)?.replayed);
    assert!(choose("q1:choice-2", Uuid::new_v4()).is_err());
    assert!(choose("q1:choice-1", request).is_err());
    let q2 = f.offer("again")?;
    assert!(
        f.chats
            .respond_to_question(f.chat, q2.turn_id, q2.item_id, 1, "q1:choice-2", request)
            .is_err()
    );
    f.chats.respond_to_question(
        f.chat,
        q2.turn_id,
        q2.item_id,
        1,
        "q1:choice-2",
        Uuid::new_v4(),
    )?;
    assert_eq!(f.settled()?.state, "completed");
    f.cli(&["send", &f.chat.to_string(), "--prompt", "ordinary"])?;
    assert_eq!(f.settled()?.answer, "ordinary reply");
    assert_eq!(f.chats.context_usage(f.chat)?, context(9102));
    assert_eq!(f.choices().len(), 2);
    assert!(f.chats.pending_questions(f.chat)?.is_empty());
    Ok(())
}

#[test]
fn what_claude_says_before_its_question_is_kept() -> io::Result<()> {
    let f = Fixture::new()?;
    let q = f.offer("words")?;
    let asked = f.chats.history(f.chat, None, 1)?.pop().unwrap();
    assert_eq!(asked.answer, "I'll ask first.");
    let id = Uuid::new_v4();
    f.chats
        .respond_to_question(f.chat, q.turn_id, q.item_id, 1, "q1:choice-2", id)?;
    let turn = f.settled()?;
    assert_eq!(turn.state, "completed", "{turn:?}");
    assert_eq!(turn.answer, "I'll ask first.\n\nprovider reply");
    Ok(())
}

#[test]
fn continuous_provider_progress_cannot_postpone_a_selected_answer() -> io::Result<()> {
    let f = Fixture::new()?;
    let q = f.offer("progress")?;
    let until = Instant::now() + Duration::from_secs(5);
    while !f.work.join("progress-ready").exists() {
        assert!(Instant::now() < until, "No provider progress");
        thread::sleep(Duration::from_millis(10));
    }
    let receipt = f.chats.respond_to_question(
        f.chat,
        q.turn_id,
        q.item_id,
        q.revision,
        "q1:choice-2",
        Uuid::new_v4(),
    )?;
    assert_eq!(receipt.status, "confirmed");
    assert!(!receipt.replayed);
    let turn = f.settled()?;
    assert_eq!(turn.state, "completed", "{turn:?}");
    assert_eq!(turn.answer, "One question.\n\nprovider reply");
    assert_eq!(f.choices().len(), 1);
    Ok(())
}

#[test]
fn missing_wrong_failed_or_disconnected_tool_results_never_report_success() -> io::Result<()> {
    for mode in ["missing", "wrong", "failed", "disconnect"] {
        let f = Fixture::new()?;
        let q = f.offer(mode)?;
        let id = Uuid::new_v4();
        let respond = || {
            f.chats
                .respond_to_question(f.chat, q.turn_id, q.item_id, 1, "q1:choice-2", id)
        };
        assert_eq!(
            respond().unwrap_err().kind(),
            io::ErrorKind::TimedOut,
            "{mode}"
        );
        let _ = f.settled()?;
        assert!(respond().is_err());
        assert_eq!(f.choices().len(), 1);
        assert!(f.chats.pending_questions(f.chat)?.is_empty());
    }
    Ok(())
}

#[test]
fn provider_withdrawal_mismatch_and_other_tools_never_receive_permission() -> io::Result<()> {
    let f = Fixture::new()?;
    for mode in ["mismatch", "subagent", "unrelated"] {
        f.send(mode)?;
        assert_eq!(f.settled()?.answer, "refused");
        assert!(f.chats.pending_questions(f.chat)?.is_empty());
    }
    let q = f.offer("withdraw")?;
    fs::write(f.work.join("withdraw"), "")?;
    assert_eq!(f.settled()?.answer, "withdrawn");
    assert!(
        f.chats
            .respond_to_question(
                f.chat,
                q.turn_id,
                q.item_id,
                1,
                "q1:choice-2",
                Uuid::new_v4()
            )
            .is_err()
    );
    let choices = f.choices();
    assert_eq!(choices.len(), 3);
    assert!(
        choices
            .iter()
            .all(|v| v["behavior"] == "deny" && v.get("updatedInput").is_none())
    );
    Ok(())
}

#[test]
fn a_first_turn_that_hits_the_usage_limit_keeps_its_session() -> io::Result<()> {
    for (mode, kept) in [("limit", true), ("unanswered", false)] {
        let f = Fixture::new()?;
        f.send(mode)?;
        assert_eq!(f.settled()?.state, "failed", "{mode}");
        assert_eq!(f.chats.thread(f.chat)?.is_some(), kept, "{mode}");
        let limit = f.chats.usage_limit(f.chat)?.unwrap();
        assert_eq!(limit.resumable, kept, "{mode}");
    }
    let f = Fixture::new()?;
    f.send("signed-out")?;
    let error = f.settled()?.error.unwrap();
    assert!(error.starts_with("Claude is not signed in."), "{error}");
    assert!(f.chats.signed_out(f.chat)?.is_some());
    Ok(())
}

#[test]
fn only_a_provider_killed_from_outside_counts_as_cut_off() -> io::Result<()> {
    let f = Fixture::new()?;
    f.cli(&["send", &f.chat.to_string(), "--prompt", "ordinary"])?;
    assert_eq!(f.settled()?.state, "completed");
    for (mode, state) in [
        ("killed", "interrupted"),
        ("killed-late", "interrupted"),
        // Ruca ends these two itself.
        ("broken", "failed"),
        ("open", "failed"),
    ] {
        f.send(mode)?;
        let turn = f.settled()?;
        assert_eq!(turn.state, state, "{mode} {turn:?}");
        let offered = Store::at(&f.profile)?.stopped_chats(&Default::default())?;
        assert_eq!(offered.len(), usize::from(state == "interrupted"), "{mode}");
    }
    Ok(())
}

#[test]
fn refusing_the_first_answer_also_rolls_back_its_new_session() -> io::Result<()> {
    let f = Fixture::new()?;
    // Simulate a failed answer write in the private test database. A reader
    // must never find a new provider thread with the first response missing.
    let db = rusqlite::Connection::open(f.profile.join("sessions/chats.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_answer BEFORE UPDATE OF answer ON turns WHEN NEW.answer='So far'
         BEGIN SELECT RAISE(ABORT,'test answer write failure'); END;",
    )
    .unwrap();
    f.send("ended")?;
    let stopped = f.settled()?;
    assert_eq!(stopped.state, "failed");
    assert!(
        stopped
            .error
            .as_deref()
            .is_some_and(|e| e.contains("test answer write failure")),
        "{stopped:?}"
    );
    assert!(stopped.answer.is_empty());
    assert_eq!(f.chats.thread(f.chat)?, None);
    Ok(())
}

#[test]
fn a_first_turn_keeps_its_session_however_it_ends_after_a_response() -> io::Result<()> {
    for (mode, state, offered) in [
        ("provider-killed", "interrupted", 1),
        ("worker-killed", "interrupted", 1),
        ("ended", "failed", 0),
        ("silent", "completed", 0),
    ] {
        let f = Fixture::new()?;
        f.send(mode)?;
        if mode == "worker-killed" {
            let until = Instant::now() + Duration::from_secs(10);
            while f.chats.thread(f.chat)?.is_none() {
                assert!(Instant::now() < until, "The running turn saved no session");
                thread::sleep(Duration::from_millis(10));
            }
            fs::write(f.work.join("saved"), "")?;
        }
        let turn = f.settled()?;
        assert_eq!(turn.state, state, "{mode}");
        let said = ["So far", "no response"][usize::from(mode == "silent")];
        assert_eq!(turn.answer, said, "{mode}");
        assert!(f.chats.thread(f.chat)?.is_some(), "{mode}");
        let found = Store::at(&f.profile)?.stopped_chats(&Default::default())?;
        assert_eq!(found.len(), offered, "{mode}");
    }
    Ok(())
}

#[test]
fn a_message_that_a_hook_kept_from_claude_is_not_answered() -> io::Result<()> {
    for older in [false, true] {
        let f = Fixture::new()?;
        if older {
            fs::write(f.work.join("older"), "")?;
        }
        f.send("held")?;
        let turn = f.settled()?;
        assert_eq!(
            (&*turn.state, &*turn.answer, turn.error.as_deref()),
            ("failed", "", Some("Blocked by hook: Frozen")),
            "{older}"
        );
        let told: Vec<_> = turn.steps.iter().map(decided::words).collect();
        let failed = "Claude SessionStart:startup hook failed (exit code 1): broken";
        assert_eq!(told, [failed, "Blocked by hook: Frozen"]);
        assert!(turn.steps.iter().all(|step| step.after() == Some(0)));
        assert!(f.chats.thread(f.chat)?.is_some());
    }
    Ok(())
}

#[test]
fn a_waiting_question_belongs_to_the_session_its_own_turn_saved() -> io::Result<()> {
    let f = Fixture::new()?;
    f.offer("single")?;
    let own = f.chats.thread(f.chat)?;
    assert!(own.is_some());
    f.chats.cancel(f.chat)?;
    assert_eq!(f.settled()?.state, "interrupted");
    assert_eq!(f.chats.thread(f.chat)?, own);
    // The user stopped it, so the chat can go on but is not offered.
    assert!(f.chats.paired_interruption(f.chat)?.is_some());
    let store = Store::at(&f.profile)?;
    assert!(store.stopped_chats(&Default::default())?.is_empty());
    assert!(f.chats.pending_questions(f.chat)?.is_empty());

    let f = Fixture::new()?;
    let taken = f.offer("single")?;
    let other = Uuid::new_v4().to_string();
    rusqlite::Connection::open(f.profile.join("sessions/chats.sqlite3"))
        .unwrap()
        .execute("UPDATE chats SET thread=?", [&other])
        .unwrap();
    assert!(f.chats.pending_questions(f.chat)?.is_empty());
    let choice = Uuid::new_v4();
    let (turn, item) = (taken.turn_id, taken.item_id);
    let answer = f
        .chats
        .respond_to_question(f.chat, turn, item, 1, "q1:choice-2", choice);
    assert_eq!(answer.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    f.chats.cancel(f.chat)?;
    f.settled()?;
    assert_eq!(f.chats.thread(f.chat)?, Some(other));
    Ok(())
}
