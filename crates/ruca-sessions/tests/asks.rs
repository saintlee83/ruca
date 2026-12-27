//! Requests of a desktop turn, through the detached worker and the database, with an offline
//! stand-in for Claude.
#![cfg(unix)]
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats, Provider, Turn,
        asks::{Answer, Ask, Picked, Wants},
        files::notes,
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

#[path = "asks/bots.rs"]
mod bots;
#[path = "asks/mcp.rs"]
mod mcp;
#[path = "asks/notices.rs"]
mod notices;
#[path = "asks/queues.rs"]
mod queues;
#[path = "asks/steers.rs"]
mod steers;
#[path = "asks/stops.rs"]
mod stops;
#[path = "asks/words.rs"]
mod words;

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

impl Drop for Chat {
    /// A failed test leaves no turn behind.
    fn drop(&mut self) {
        let Ok(chats) = self.chats() else { return };
        let Ok(turns) = chats.history(self.id, None, 1) else {
            return;
        };
        let runs = |turn: &Turn| ["queued", "running"].contains(&&*turn.state);
        if !turns.last().is_some_and(runs) {
            return;
        }
        let _ = chats.cancel(self.id);
        // Its folder has to outlast it.
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end
            && let Ok(turns) = chats.history(self.id, None, 1)
            && turns.last().is_some_and(runs)
        {
            thread::sleep(Duration::from_millis(20));
        }
    }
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
fn the_files_of_an_answer_reach_claude_and_stay_with_the_chat() -> io::Result<()> {
    alone(
        "the_files_of_an_answer_reach_claude_and_stay_with_the_chat",
        |f| {
            let chats = f.chats()?;
            let file = |name: &str| {
                let id = chats.attachment_start(f.id, name, 4, None)?.id;
                chats.attachment_append(f.id, id, 0, b"text")?;
                chats.attachment_commit(f.id, id)?;
                chats.lay_file(f.id, id)
            };
            f.send("questions")?;
            let ask = f.waiting()?;
            let files = [file("notes.txt")?, file("shot.png")?];
            let late = file("late.txt")?;
            let answer = |files: &[_]| {
                let none = Picked::default();
                let other = format!("See this{}", notes(files));
                let options = vec![];
                Answer::Picked(vec![none.clone(), Picked { options, other }, none])
            };
            assert!(chats.answer_ask(f.id, ask.item, &answer(&files))?);
            // Another window's answer comes too late, and what it brought can be let go of.
            let second = answer(std::slice::from_ref(&late));
            assert!(!chats.answer_ask(f.id, ask.item, &second)?);
            for file in files.iter().chain([&late]) {
                chats.discard_unused_attachment(f.id, file.id)?;
            }
            assert!(!Path::new(&late.path).exists());
            assert_eq!(f.settled()?.state, "completed");
            let told = &f.replies()?[0]["response"]["updatedInput"]["answers"];
            let told = told["Which parts?"].as_str().unwrap();
            for file in &files {
                assert!(told.contains(&file.path), "{told}");
                assert_eq!(fs::read(&file.path)?, b"text");
            }
            let ask = chats.asks(f.id, Some(1..=u64::MAX >> 1))?.remove(0);
            assert_eq!(
                ask.said,
                "You answered: Which parts? → See this [notes.txt, shot.png]"
            );
            assert_eq!(ask.files, files);
            assert_eq!(ask.pictures, [files[1].id]);
            Ok(())
        },
    )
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

/// The next plan shown, with its request.
fn plan(f: &Chat) -> io::Result<(Uuid, String)> {
    let ask = f.waiting()?;
    let Some(Wants::Plan(plan)) = ask.waiting else {
        panic!("{ask:?}")
    };
    assert_eq!(plan.file.as_deref(), Some("/plans/a.md"));
    assert_eq!(ask.plan.as_ref(), Some(&plan.text));
    Ok((ask.item, plan.text))
}

fn answer(f: &Chat, item: Uuid, answer: Answer) -> io::Result<()> {
    assert!(f.chats()?.answer_ask(f.id, item, &answer)?);
    // The worker takes it before the next request comes.
    f.until(|chats| {
        let still = chats.asks(f.id, None)?.iter().any(|ask| ask.item == item);
        Ok((!still).then_some(()))
    })
}

#[test]
fn a_plan_is_revised_then_approved_and_only_then_the_chat_s_mode_applies() -> io::Result<()> {
    alone(
        "a_plan_is_revised_then_approved_and_only_then_the_chat_s_mode_applies",
        |f| {
            f.chats()?.set_permission(f.id, Some("full-access"))?;
            f.chats()?.set_plan_mode(f.id, true)?;
            f.send("plan")?;
            // The edit was refused without a card. A command can be allowed, but only once: leave
            // for the rest of the turn would end Plan mode.
            let ask = f.waiting()?;
            let Some(Wants::Tool(tool)) = &ask.waiting else {
                panic!("{ask:?}")
            };
            assert!(tool.name == "Bash" && tool.turn.is_empty());
            assert!(
                f.chats()?
                    .answer_ask(f.id, ask.item, &Answer::Turn)
                    .is_err()
            );
            answer(f, ask.item, Answer::Deny(None))?;
            let (first, text) = plan(f)?;
            assert_eq!(text, "# Plan 5\n\n1. Write it");
            assert!(f.chats()?.answer_ask(f.id, first, &Answer::Turn).is_err());
            answer(f, first, Answer::Deny(Some("Test it too".into())))?;
            let (second, _) = plan(f)?;
            assert_eq!(f.chats()?.plan_mode(f.id)?, Some(true));
            answer(f, second, Answer::Once)?;
            assert_eq!(f.settled()?.state, "completed");
            assert_eq!(f.chats()?.plan_mode(f.id)?, Some(false));

            let lines = fs::read_to_string(f.dir.join("replies.jsonl"))?;
            let lines: Vec<Value> = lines
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            let given = |line: &Value| line["response"]["response"]["behavior"].clone();
            assert_eq!(
                lines[4]["response"]["response"]["message"],
                "The user asked you to keep planning and said:\nTest it too"
            );
            // Claude itself never gets more than leave to ask.
            assert_eq!(
                lines[5]["request"],
                json!({"subtype":"set_permission_mode","mode":"default"})
            );
            assert_eq!(given(&lines[6]), "allow");
            assert_eq!(
                lines[6]["response"]["response"]["updatedInput"]["plan"],
                "# Plan 6\n\n1. Write it"
            );
            // Full access from here on, and what the user's own rules ask for is still refused.
            assert_eq!(given(&lines[7]), "allow");
            assert_eq!(given(&lines[8]), "deny");
            let asks = f.chats()?.asks(f.id, Some(1..=9))?;
            assert_eq!(
                asks[1..]
                    .iter()
                    .map(|ask| (ask.said.as_str(), ask.plan.as_deref()))
                    .collect::<Vec<_>>(),
                [
                    (
                        "You asked Claude to keep planning: Test it too",
                        Some("# Plan 5\n\n1. Write it")
                    ),
                    ("You approved the plan", Some("# Plan 6\n\n1. Write it")),
                ]
            );
            f.send("tool")?;
            f.settled()?;
            let modes = fs::read_to_string(f.dir.join("modes"))?;
            assert_eq!(modes, "plan\nbypassPermissions\n");
            Ok(())
        },
    )
}

#[test]
fn an_approved_plan_goes_on_with_what_the_chat_permits_by_then() -> io::Result<()> {
    alone(
        "an_approved_plan_goes_on_with_what_the_chat_permits_by_then",
        |f| {
            f.chats()?.set_permission(f.id, Some("full-access"))?;
            f.chats()?.set_plan_mode(f.id, true)?;
            for (permission, mode) in [("accept-edits", "acceptEdits"), ("ask", "default")] {
                f.chats()?.set_plan_mode(f.id, true)?;
                let _ = fs::remove_file(f.dir.join("replies.jsonl"));
                f.send("plan")?;
                answer(f, f.waiting()?.item, Answer::Once)?;
                let (item, _) = plan(f)?;
                f.chats()?.set_permission(f.id, Some(permission))?;
                answer(f, item, Answer::Once)?;
                // Both of the last calls are the user's to allow.
                for tool in ["Write", "Bash"] {
                    let ask = f.waiting()?;
                    assert!(matches!(&ask.waiting, Some(Wants::Tool(t)) if t.name == tool));
                    answer(f, ask.item, Answer::Once)?;
                }
                f.settled()?;
                let sent = fs::read_to_string(f.dir.join("replies.jsonl"))?;
                assert!(sent.contains(&format!(r#""mode":"{mode}""#)), "{sent}");
            }
            Ok(())
        },
    )
}

#[test]
fn a_plan_nobody_approved_leaves_the_chat_planning_and_no_card() -> io::Result<()> {
    alone(
        "a_plan_nobody_approved_leaves_the_chat_planning_and_no_card",
        |f| {
            let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
            f.chats()?.set_permission(f.id, Some("full-access"))?;
            f.chats()?.set_plan_mode(f.id, true)?;
            let queued = f.chats()?.attended().queue_add(f.id, "plan".into())?;
            f.chats()?.set_plan_mode(f.id, false)?;
            // Without somebody at the desktop it is not sent at all, rather than unplanned.
            let send = |chats: Chats| chats.queue_send(f.id, queued.id, queued.revision, worker);
            assert!(send(f.chats()?).is_err());
            assert_eq!(f.chats()?.queue_list(f.id)?.len(), 1);
            send(f.chats()?.attended())?;
            answer(f, f.waiting()?.item, Answer::Deny(None))?;
            let (item, text) = plan(f)?;
            f.chats()?.cancel(f.id)?;
            assert_eq!(f.settled()?.state, "interrupted");
            assert!(!f.chats()?.answer_ask(f.id, item, &Answer::Once)?);
            let last = f.chats()?.asks(f.id, Some(1..=9))?.pop().unwrap();
            assert_eq!(last.said, "Ended without an answer: Claude's plan");
            assert_eq!((last.waiting, last.plan), (None, Some(text)));
            assert_eq!(f.chats()?.plan_mode(f.id)?, Some(true));
            // The next message is planned as well, but not one from afar.
            f.send("tool")?;
            answer(f, f.waiting()?.item, Answer::Once)?;
            f.settled()?;
            f.chats()?.send(f.id, "tool", worker)?;
            assert_eq!(f.settled()?.answer, "nobody to ask");
            let modes = fs::read_to_string(f.dir.join("modes"))?;
            assert_eq!(modes, "plan\nplan\n");
            Ok(())
        },
    )
}
