//! Requests of a desktop turn, through the detached worker and the database, with an offline
//! stand-in for Claude.
#![cfg(unix)]
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats, Provider, Turn,
        asks::{Answer, Ask, Picked, Wants},
    },
};
use serde_json::{Value, json};
use std::{
    env, fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

/// Runs `name` again as a process of its own, whose environment the worker inherits.
fn alone(name: &str, test: fn(&Chat) -> io::Result<()>) -> io::Result<()> {
    if env::var_os("RUCA_ASKS_FIXTURE").is_some() {
        return test(&Chat::new()?);
    }
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    let claude = dir.join("claude");
    fs::write(&claude, include_bytes!("fixtures/ask-provider.py"))?;
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700))?;
    let path = env::join_paths(
        std::iter::once(dir.clone()).chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let output = Command::new(env::current_exe()?)
        .env("RUCA_ASKS_FIXTURE", "1")
        .env("HOME", &dir)
        .env("RUCA_HOME", dir.join("profile"))
        .env("PATH", path)
        .current_dir(&dir)
        .args(["--exact", name, "--nocapture"])
        .output()?;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

struct Chat {
    dir: PathBuf,
    id: Uuid,
}

impl Chat {
    fn new() -> io::Result<Self> {
        let dir = env::current_dir()?;
        let mut chat = Self {
            dir,
            id: Uuid::nil(),
        };
        chat.id = chat.chats()?.create(&chat.dir, Provider::Claude)?;
        Ok(chat)
    }

    /// Opened again each time, as another window or a restarted Ruca would.
    fn chats(&self) -> io::Result<Chats> {
        Store::at(&self.dir.join("profile"))?.chats()
    }

    fn send(&self, mode: &str) -> io::Result<()> {
        let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
        self.chats()?.attended().send(self.id, mode, worker)?;
        Ok(())
    }

    fn until<T>(&self, mut ready: impl FnMut(&Chats) -> io::Result<Option<T>>) -> io::Result<T> {
        let end = Instant::now() + Duration::from_secs(90);
        let chats = self.chats()?;
        loop {
            if let Some(found) = ready(&chats)? {
                return Ok(found);
            }
            let turn = chats.history(self.id, None, 1)?;
            assert!(Instant::now() < end, "still waiting: {turn:?}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn waiting(&self) -> io::Result<Ask> {
        self.until(|chats| {
            let turn = chats.history(self.id, None, 1)?.pop().unwrap();
            assert!(["queued", "running"].contains(&&*turn.state), "{turn:?}");
            Ok(chats.asks(self.id, None)?.pop())
        })
    }

    fn settled(&self) -> io::Result<Turn> {
        self.until(|chats| {
            let turn = chats.history(self.id, None, 1)?.pop().unwrap();
            Ok((!["queued", "running"].contains(&&*turn.state)).then_some(turn))
        })
    }

    fn replies(&self) -> io::Result<Vec<Value>> {
        fs::read_to_string(self.dir.join("replies.jsonl"))?
            .lines()
            .map(|line| Ok(serde_json::from_str::<Value>(line)?["response"].clone()))
            .collect()
    }

    /// What the last turn's requests came to.
    fn said(&self) -> io::Result<Vec<String>> {
        let asks = self.chats()?.asks(self.id, Some(1..=u64::MAX >> 1))?;
        assert!(asks.iter().all(|ask| ask.waiting.is_none()));
        Ok(asks.into_iter().map(|ask| ask.said).collect())
    }
}

fn command() -> Value {
    json!({"command":"echo one\necho \u{202e}two","timeout":5})
}

#[test]
fn a_tool_waits_for_one_answer_and_runs_as_it_was_shown() -> io::Result<()> {
    alone(
        "a_tool_waits_for_one_answer_and_runs_as_it_was_shown",
        |f| {
            f.send("tool")?;
            let ask = f.waiting()?;
            let Some(Wants::Tool(tool)) = &ask.waiting else {
                panic!("{ask:?}")
            };
            assert_eq!(
                tool.input,
                [
                    ("command".into(), "echo one\necho \u{202e}two".into()),
                    ("timeout".into(), "5".into())
                ]
            );
            assert_eq!(tool.reason.as_deref(), Some("Not allowed yet"));
            assert_eq!(tool.turn, ["Bash(echo:*)"]);
            assert!(!ask.subagent);
            let snapshot = f.chats()?.activity_snapshot(f.id, &f.dir)?.unwrap();
            assert!(snapshot.asking && snapshot.state == "running");
            // Time passes, and other chats and other answers do nothing.
            thread::sleep(Duration::from_millis(600));
            let chats = f.chats()?;
            let other = chats.create(&f.dir, Provider::Claude)?;
            assert!(!chats.answer_ask(other, ask.item, &Answer::Once)?);
            assert!(!chats.answer_ask(f.id, Uuid::new_v4(), &Answer::Once)?);
            assert!(chats.answer_ask(f.id, ask.item, &Answer::Dismiss).is_err());
            assert!(f.replies().is_err());
            // Of two windows, one answers.
            assert!(chats.answer_ask(f.id, ask.item, &Answer::Once)?);
            assert!(!f.chats()?.answer_ask(f.id, ask.item, &Answer::Deny(None))?);
            let turn = f.settled()?;
            assert_eq!(
                (turn.state.as_str(), turn.answer.as_str()),
                ("completed", "done")
            );
            assert_eq!(f.replies()?[0]["request_id"], "ask-1");
            assert_eq!(
                f.replies()?[0]["response"],
                json!({"behavior":"allow","updatedInput":command(),"toolUseID":"toolu_1"})
            );
            assert_eq!(f.said()?, ["You allowed Bash"]);
            assert!(!f.chats()?.activity_snapshot(f.id, &f.dir)?.unwrap().asking);

            // The same request in a later turn is another one: the old card does nothing.
            f.send("tool")?;
            let again = f.waiting()?;
            assert_ne!(again.item, ask.item);
            assert!(!f.chats()?.answer_ask(f.id, ask.item, &Answer::Once)?);
            assert!(f.chats()?.answer_ask(f.id, again.item, &Answer::Turn)?);
            f.settled()?;
            // For the session only, never in the settings file Claude suggests.
            assert_eq!(
                f.replies()?[1]["response"]["updatedPermissions"],
                json!([{"type":"addRules","behavior":"allow","destination":"session",
                "rules":[{"toolName":"Bash","ruleContent":"echo:*"}]}])
            );

            f.send("tool")?;
            let words = Answer::Deny(Some("Use printf".into()));
            assert!(f.chats()?.answer_ask(f.id, f.waiting()?.item, &words)?);
            f.settled()?;
            assert_eq!(
                f.replies()?[2]["response"],
                json!({"behavior":"deny","toolUseID":"toolu_1",
                "message":"The user denied this action and said:\nUse printf"})
            );
            Ok(())
        },
    )
}

#[test]
fn several_questions_take_picks_words_and_skips() -> io::Result<()> {
    alone("several_questions_take_picks_words_and_skips", |f| {
        // Full access asks for no tool, but a question is the user's to answer.
        f.chats()?.set_permission(f.id, Some("full-access"))?;
        f.send("questions")?;
        let ask = f.waiting()?;
        let chats = f.chats()?;
        let pick = |options: &[usize], other: &str| Picked {
            options: options.to_vec(),
            other: other.into(),
        };
        let none = || pick(&[], "");
        for bad in [
            vec![none(), none(), none()],
            vec![pick(&[0], ""), none()],
            vec![pick(&[0, 1], ""), none(), none()],
            vec![pick(&[2], ""), none(), none()],
            vec![pick(&[0], "both"), none(), none()],
        ] {
            assert!(
                chats
                    .answer_ask(f.id, ask.item, &Answer::Picked(bad))
                    .is_err()
            );
        }
        let answer = Answer::Picked(vec![pick(&[1], ""), pick(&[2, 0], " a demo "), none()]);
        assert!(chats.answer_ask(f.id, ask.item, &answer)?);
        assert_eq!(f.settled()?.state, "completed");
        let reply = &f.replies()?[0]["response"];
        assert_eq!(reply["behavior"], "allow");
        assert_eq!(
            reply["updatedInput"]["questions"].as_array().unwrap().len(),
            3
        );
        assert_eq!(
            reply["updatedInput"]["answers"],
            json!({"Which language?":"한국어 — 한글로 작성","Which parts?":"Code, Docs, a demo"})
        );
        // A tool is refused without a card there, as before.
        f.send("tool")?;
        assert_eq!(f.settled()?.state, "completed");
        assert_eq!(f.replies()?[1]["response"]["behavior"], "deny");
        assert_eq!(f.said()?.len(), 1);
        Ok(())
    })
}

#[test]
fn what_cannot_be_shown_is_refused_and_the_turn_goes_on() -> io::Result<()> {
    alone(
        "what_cannot_be_shown_is_refused_and_the_turn_goes_on",
        |f| {
            f.send("refused")?;
            assert_eq!(f.settled()?.state, "completed");
            let replies = f.replies()?;
            assert_eq!(replies.len(), 5);
            for reply in &replies[..4] {
                assert_eq!(reply["response"]["behavior"], "deny", "{reply}");
                assert!(reply["response"]["message"].as_str().unwrap().len() > 20);
            }
            assert_eq!(replies[4]["subtype"], "error");
            assert!(f.said()?.is_empty());
            // A request that no reply can name must not leave the turn waiting.
            f.send("nameless")?;
            let turn = f.settled()?;
            assert_eq!(turn.state, "failed");
            assert!(turn.error.unwrap().contains("cannot be answered"));
            Ok(())
        },
    )
}

#[test]
fn a_request_ends_unanswered_with_its_turn_or_when_claude_takes_it_back() -> io::Result<()> {
    alone(
        "a_request_ends_unanswered_with_its_turn_or_when_claude_takes_it_back",
        |f| {
            let ended = "Ended without an answer: Bash";
            f.send("withdrawn")?;
            let ask = f.waiting()?;
            fs::write(f.dir.join("withdraw"), "")?;
            assert_eq!(f.settled()?.state, "completed");
            assert!(!f.chats()?.answer_ask(f.id, ask.item, &Answer::Once)?);
            assert_eq!(f.said()?, [ended]);

            f.send("stop")?;
            let ask = f.waiting()?;
            f.chats()?.cancel(f.id)?;
            assert_eq!(f.settled()?.state, "interrupted");
            assert!(!f.chats()?.answer_ask(f.id, ask.item, &Answer::Once)?);

            f.send("worker")?;
            let ask = f.waiting()?;
            fs::write(f.dir.join("asked"), "")?;
            assert_eq!(f.settled()?.state, "interrupted");
            assert!(!f.chats()?.answer_ask(f.id, ask.item, &Answer::Once)?);
            assert_eq!(f.said()?, [ended; 3]);
            assert!(f.replies().is_err());
            Ok(())
        },
    )
}

#[test]
fn a_subagent_s_request_outlives_the_reply_and_queued_messages_ask_too() -> io::Result<()> {
    alone(
        "a_subagent_s_request_outlives_the_reply_and_queued_messages_ask_too",
        |f| {
            f.send("background")?;
            let ask = f.waiting()?;
            assert!(ask.subagent);
            assert!(f.chats()?.answer_ask(f.id, ask.item, &Answer::Once)?);
            assert_eq!(f.settled()?.state, "completed");
            assert_eq!(f.replies()?[0]["response"]["behavior"], "allow");

            let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
            let chats = f.chats()?.attended();
            let queued = chats.queue_add(f.id, "queued".into())?;
            chats.queue_send(f.id, queued.id, queued.revision, worker)?;
            assert!(
                f.chats()?
                    .answer_ask(f.id, f.waiting()?.item, &Answer::Deny(None))?
            );
            f.settled()?;
            // Without somebody at the desktop Claude is not given anyone to ask.
            f.chats()?.send(f.id, "tool", worker)?;
            assert_eq!(f.settled()?.answer, "nobody to ask");
            Ok(())
        },
    )
}
