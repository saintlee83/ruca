//! Rewind to here through the detached worker, with offline agents that have
//! sessions on disk.
#![cfg(unix)]
use ruca_sessions::{
    Store, Uuid,
    chat::{Chats, Provider, Turn, rewind::Rewind},
};
use rusqlite::{Connection, params};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[path = "fixtures/program.rs"]
mod program;

#[path = "rewind/cli_session.rs"]
mod cli_session;
#[path = "rewind/codex.rs"]
mod codex;
#[path = "rewind/files.rs"]
mod files;
#[path = "rewind/gemini.rs"]
mod gemini;
#[path = "rewind/sessions.rs"]
mod sessions;

/// Runs `name` again as a process of its own, whose environment the worker inherits.
fn alone(name: &str, test: fn(&Chat) -> io::Result<()>) -> io::Result<()> {
    if env::var_os("RUCA_REWIND_FIXTURE").is_some() {
        return test(&Chat::new(match name.split("::").next() {
            Some("codex") => Provider::Codex,
            Some("gemini") => Provider::Gemini,
            Some("sessions") if name.contains("opencode") => Provider::OpenCode,
            Some("sessions") => Provider::Copilot,
            _ => Provider::Claude,
        })?);
    }
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?.join("work");
    fs::create_dir(&dir)?;
    let agents: [(&str, &[u8]); 5] = [
        ("claude", include_bytes!("fixtures/rewind-provider.py")),
        ("codex", include_bytes!("fixtures/rewind-codex.py")),
        ("opencode", include_bytes!("fixtures/rewind-opencode.py")),
        ("copilot", include_bytes!("fixtures/rewind-copilot.py")),
        ("gemini", include_bytes!("fixtures/rewind-gemini.py")),
    ];
    for (name, program) in agents {
        let agent = dir.join(name);
        fs::write(&agent, program)?;
        program::executable(&agent)?;
    }
    let path = env::join_paths(
        std::iter::once(dir.clone()).chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let output = Command::new(env::current_exe()?)
        .env("RUCA_REWIND_FIXTURE", "1")
        .env("HOME", &dir)
        .env("CLAUDE_CONFIG_DIR", dir.join("kept"))
        .env("CODEX_HOME", dir.join("codex-home"))
        .env("XDG_DATA_HOME", dir.join("data"))
        .env_remove("OPENCODE_DB")
        .env("COPILOT_HOME", dir.join("copilot-home"))
        .env_remove("GEMINI_CLI_HOME")
        .env("RUCA_HOME", dir.with_file_name("profile"))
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
    fn new(agent: Provider) -> io::Result<Self> {
        let dir = env::current_dir()?;
        let id = Store::at(&dir.with_file_name("profile"))?
            .chats()?
            .create(&dir, agent)?;
        Ok(Self { dir, id })
    }

    /// Opened again each time, as another window or a restarted Ruca would.
    fn chats(&self) -> io::Result<Chats> {
        Store::at(&self.profile())?.chats()
    }

    fn profile(&self) -> PathBuf {
        self.dir.with_file_name("profile")
    }

    fn start(&self, prompt: &str) -> io::Result<u64> {
        let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
        self.chats()?.attended().send(self.id, prompt, worker)
    }

    fn until(&self, ready: impl Fn(&Turn) -> bool) -> io::Result<Turn> {
        let end = Instant::now() + Duration::from_secs(90);
        loop {
            let turn = self.chats()?.history(self.id, None, 1)?.pop().unwrap();
            if ready(&turn) {
                return Ok(turn);
            }
            assert!(Instant::now() < end, "still waiting: {turn:?}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn send(&self, prompt: &str) -> io::Result<Turn> {
        self.start(prompt)?;
        self.until(|turn| !["queued", "running"].contains(&&*turn.state))
    }

    /// Stops a message that the agent has written down, but not answered yet.
    fn hold(&self, prompt: &str) -> io::Result<()> {
        self.start(prompt)?;
        let end = Instant::now() + Duration::from_secs(90);
        while !self.dir.join(prompt).exists() {
            assert!(Instant::now() < end, "{prompt} did not start");
            thread::sleep(Duration::from_millis(20));
        }
        fs::remove_file(self.dir.join(prompt))?;
        self.chats()?.cancel(self.id)?;
        let turn = self.until(|turn| turn.state != "running")?;
        assert_eq!(turn.answer, "");
        Ok(())
    }

    fn turns(&self) -> io::Result<Vec<Turn>> {
        self.chats()?.history(self.id, None, 100)
    }

    fn said(&self) -> io::Result<Vec<String>> {
        Ok(self.turns()?.into_iter().map(|turn| turn.prompt).collect())
    }

    fn thread(&self) -> io::Result<Option<String>> {
        self.chats()?.thread(self.id)
    }

    fn review(&self, turn: &Turn) -> io::Result<Rewind> {
        self.chats()?.review_rewind(self.id, turn.number)
    }

    fn rewind(&self, turn: &Turn) -> io::Result<()> {
        self.chats()?.rewind(&self.review(turn)?)
    }

    fn undo(&self) -> io::Result<()> {
        let undo = self.chats()?.rewind_undo(self.id)?.unwrap();
        assert_eq!(self.chats()?.undo_rewind(&undo, None)?, None);
        Ok(())
    }

    fn refused(&self, turn: &Turn, why: &str) -> io::Result<()> {
        let before = (serde_json::to_string(&self.turns()?)?, self.thread()?);
        let said = self.review(turn).unwrap_err().to_string();
        assert!(said.contains(why), "{said}");
        let after = (serde_json::to_string(&self.turns()?)?, self.thread()?);
        assert_eq!(before, after);
        Ok(())
    }

    /// What the last Claude was told of the conversation it goes on with.
    fn resumed(&self) -> io::Result<Vec<String>> {
        let all = fs::read_to_string(self.dir.join("argv.jsonl"))?;
        let args: Vec<String> = serde_json::from_str(all.lines().last().unwrap())?;
        let at = args.iter().position(|arg| arg == "--resume");
        Ok(at.map_or_else(Vec::new, |at| args[at..].to_vec()))
    }

    fn session(&self, thread: &str) -> PathBuf {
        self.dir.join(format!("kept/projects/here/{thread}.jsonl"))
    }
}

#[test]
fn the_agent_goes_on_from_before_the_message_and_keeps_its_own_history() -> io::Result<()> {
    alone(
        "the_agent_goes_on_from_before_the_message_and_keeps_its_own_history",
        |chat| {
            let one = chat.send("one")?;
            let two = chat.send("two")?;
            let three = chat.send("three")?;
            let four = chat.send("four")?;
            assert_eq!(four.answer, "one two three four");
            let first = chat.thread()?.unwrap();
            let kept = fs::read(chat.session(&first))?;
            let shown = chat.review(&three)?;
            assert_eq!((shown.prompt.as_str(), shown.later), ("three", 1));
            assert!(!shown.starts_over());

            chat.chats()?.rewind(&shown)?;
            // Going back alone starts no agent.
            let argv = || fs::read_to_string(chat.dir.join("argv.jsonl"));
            assert_eq!(argv()?.lines().count(), 4);
            assert_eq!(
                serde_json::to_string(&chat.turns()?)?,
                serde_json::to_string(&[&one, &two])?
            );
            assert_eq!(chat.thread()?, None);

            let again = chat.send("again")?;
            assert_eq!(again.answer, "one two again");
            // The number of a turn that is gone names no other one.
            assert!(again.number > four.number);
            let resumed = chat.resumed()?;
            assert_eq!(resumed[..3], ["--resume", &first, "--resume-session-at"]);
            assert_eq!(resumed[4..], ["--fork-session"]);
            let fork = chat.thread()?.unwrap();
            assert_ne!(fork, first);
            assert_eq!(fs::read(chat.session(&first))?, kept);

            assert_eq!(chat.send("more")?.answer, "one two again more");
            assert_eq!(chat.resumed()?, ["--resume", &fork]);

            // Back beyond the fork, into the first session again.
            chat.rewind(&two)?;
            assert_eq!(chat.send("other")?.answer, "one other");
            assert_eq!(chat.resumed()?[1], first);
            assert_eq!(chat.said()?, ["one", "other"]);

            let shown = chat.review(&one)?;
            assert!(shown.starts_over());
            chat.chats()?.rewind(&shown)?;
            assert!(chat.turns()?.is_empty());
            assert_eq!(chat.send("new")?.answer, "new");
            assert!(chat.resumed()?.is_empty());
            // Seven completed turns went, and their tokens were spent.
            let usage = chat.chats()?.workspace_usage(&chat.dir, 1, None, false)?;
            assert_eq!(usage.buckets[0].completed_turns, 8);
            assert_eq!(usage.buckets[0].output_tokens, Some(16));
            Ok(())
        },
    )
}

#[test]
fn after_an_undo_the_agent_goes_on_in_its_own_session() -> io::Result<()> {
    alone(
        "after_an_undo_the_agent_goes_on_in_its_own_session",
        |chat| {
            chat.send("one")?;
            let two = chat.send("two")?;
            let three = chat.send("three")?;
            let first = chat.thread()?;
            let before = serde_json::to_string(&chat.turns()?)?;
            chat.rewind(&two)?;
            // A fork made meanwhile has nothing to do with it.
            let fork = chat.chats()?.fork(chat.id, chat.turns()?[0].number)?;
            chat.undo()?;
            assert_eq!(serde_json::to_string(&chat.turns()?)?, before);
            assert_eq!(chat.thread()?, first);
            assert_eq!(chat.send("four")?.answer, "one two three four");
            assert_eq!(chat.resumed()?, ["--resume", first.as_ref().unwrap()]);
            assert_eq!(chat.thread()?, first);
            let fork = Chat {
                dir: chat.dir.clone(),
                id: fork,
            };
            assert_eq!(fork.send("else")?.answer, "one else");

            // Undone after the user went on in Claude's own terminal: Claude knows that too.
            chat.rewind(&three)?;
            let mut claude = Command::new(chat.dir.join("claude"))
                .args(["--resume", first.as_ref().unwrap()])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .spawn()?;
            io::Write::write_all(&mut claude.stdin.take().unwrap(), b"cli")?;
            assert!(claude.wait()?.success());
            chat.undo()?;
            assert_eq!(chat.send("five")?.answer, "one two three four cli five");

            // A message that did not reach Claude leaves it as it is, and what went comes back.
            let kept = chat.said()?;
            chat.rewind(&three)?;
            fs::write(chat.dir.join("broken"), "")?;
            let again = chat.send("again")?;
            assert_eq!(again.state, "failed");
            fs::remove_file(chat.dir.join("broken"))?;
            chat.undo()?;
            assert_eq!(chat.said()?[..5], kept);
            assert_eq!(chat.said()?[5], "again");
            assert_eq!(chat.thread()?, first);
            assert_eq!(chat.send("six")?.answer, "one two three four cli five six");
            // So does one that is stopped, or taken back too. The undo then brings back all.
            chat.rewind(&three)?;
            chat.hold("hold")?;
            let hold = chat.turns()?.pop().unwrap();
            chat.rewind(&hold)?;
            assert_eq!(chat.said()?, ["one", "two"]);
            chat.undo()?;
            assert_eq!(chat.said()?.len(), 8);
            assert_eq!(chat.thread()?, first);
            // One that Claude got ends it, and what was kept goes with its end.
            chat.rewind(&three)?;
            assert_eq!(chat.send("again")?.answer, "one two again");
            assert_eq!(chat.chats()?.rewind_undo(chat.id)?, None);
            let db = Connection::open(chat.profile().join("sessions/chats.sqlite3")).unwrap();
            let kept = "SELECT count(*) FROM turns WHERE prompt IN ('three','four','five','hold')";
            // The worker tidies up once its turn has ended.
            let end = Instant::now() + Duration::from_secs(90);
            while db.query_row(kept, [], |r| r.get(0)) != Ok(0) {
                assert!(Instant::now() < end, "still kept");
                thread::sleep(Duration::from_millis(20));
            }
            Ok(())
        },
    )
}

#[test]
fn a_fork_knows_the_reply_and_no_more_while_its_chat_goes_on() -> io::Result<()> {
    alone(
        "a_fork_knows_the_reply_and_no_more_while_its_chat_goes_on",
        |chat| {
            chat.send("one")?;
            let two = chat.send("two")?;
            chat.send("three")?;
            let first = chat.thread()?.unwrap();
            chat.start("wait")?;
            chat.until(|turn| turn.answer.ends_with("wait"))?;
            let argv = || fs::read_to_string(chat.dir.join("argv.jsonl"));
            let started = argv()?.lines().count();

            let fork = |turn: &Turn| -> io::Result<Chat> {
                let id = chat.chats()?.fork(chat.id, turn.number)?;
                let dir = chat.dir.clone();
                Ok(Chat { dir, id })
            };
            let other = fork(&two)?;
            let (late, broken) = (fork(&two)?, fork(&two)?);
            // Forking alone starts no agent, and the turn that runs goes on.
            assert_eq!(argv()?.lines().count(), started);
            assert_eq!(chat.until(|_| true)?.state, "running");
            assert_eq!(other.send("else")?.answer, "one two else");
            assert_eq!(chat.resumed()?[1], first);
            let own = other.thread()?.unwrap();
            assert_ne!(own, first);
            assert_eq!(other.send("more")?.answer, "one two else more");
            assert_eq!(chat.resumed()?, ["--resume", &own]);
            assert_eq!(other.said()?, ["one", "two", "else", "more"]);

            chat.chats()?.cancel(chat.id)?;
            chat.until(|turn| turn.state != "running")?;
            assert_eq!(chat.send("four")?.answer, "one two three wait four");
            assert_eq!(chat.thread()?.unwrap(), first);

            // The first message of a fork that failed can be sent again.
            fs::write(chat.dir.join("broken"), "")?;
            assert_eq!(broken.send("a")?.state, "failed");
            fs::remove_file(chat.dir.join("broken"))?;
            assert_eq!(broken.send("b")?.answer, "one two b");

            // Claude would go on from a summary of all that came after the reply.
            chat.send("summarize")?;
            let started = argv()?.lines().count();
            let failed = late.send("late")?;
            assert_eq!(failed.state, "failed");
            assert!(failed.error.unwrap().contains("has summarized"));
            assert_eq!(argv()?.lines().count(), started);
            Ok(())
        },
    )
}

/// Asks in a side chat, as `/btw` does, and waits for the answer.
fn aside(chat: &Chat, question: &str) -> io::Result<(Chat, Turn)> {
    let chats = chat.chats()?.attended();
    let turn = chats.newest_reply(chat.id)?.unwrap();
    let (id, asked) = chats.fork_asking(chat.id, turn, Some(question.into()))?;
    let asked = asked.unwrap();
    let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    let send = || chats.queue_send(id, asked.id, asked.revision, worker);
    // As if another window sent it too.
    assert_eq!(send()?, send()?);
    assert!(chats.queue_list(id)?.is_empty());
    let dir = chat.dir.clone();
    let side = Chat { dir, id };
    let ended = side.until(|turn| !["queued", "running"].contains(&&*turn.state))?;
    Ok((side, ended))
}

/// Side questions beside a chat that works, whichever agent it is.
fn asked_beside(chat: &Chat) -> io::Result<()> {
    chat.send("one")?;
    chat.send("two")?;
    let thread = chat.thread()?;
    chat.start("wait")?;
    chat.until(|turn| turn.answer.ends_with("wait"))?;
    let (side, ended) = aside(chat, "aside")?;
    assert_eq!(ended.answer, "one two aside");
    assert_eq!(side.said()?, ["one", "two", "aside"]);
    assert_eq!(side.send("more")?.answer, "one two aside more");

    // One the agent could not start with is told of in the side chat, which can go on.
    fs::write(chat.dir.join("broken"), "")?;
    let (side, ended) = aside(chat, "again")?;
    assert_eq!((&*ended.state, &*ended.prompt), ("failed", "again"));
    fs::remove_file(chat.dir.join("broken"))?;
    assert_eq!(side.send("again")?.answer, "one two again");

    // The chat worked all the time, in its own session, and knows nothing of all that.
    assert_eq!(chat.until(|_| true)?.state, "running");
    assert_eq!(chat.said()?, ["one", "two", "wait"]);
    chat.chats()?.cancel(chat.id)?;
    chat.until(|turn| turn.state != "running")?;
    assert_eq!(chat.send("four")?.answer, "one two wait four");
    assert_eq!(chat.thread()?, thread);
    Ok(())
}

#[test]
fn side_questions_are_asked_once_and_their_chat_learns_nothing() -> io::Result<()> {
    let name = "side_questions_are_asked_once_and_their_chat_learns_nothing";
    alone(name, asked_beside)
}

#[test]
fn a_turn_that_cannot_start_leaves_the_way_back_open() -> io::Result<()> {
    alone(
        "a_turn_that_cannot_start_leaves_the_way_back_open",
        |chat| {
            chat.send("one")?;
            let two = chat.send("two")?;
            let first = chat.thread()?.unwrap();
            chat.rewind(&two)?;
            fs::write(chat.dir.join("broken"), "")?;
            let failed = chat.send("again")?;
            assert_eq!(failed.state, "failed");
            assert_eq!(chat.thread()?, None);
            fs::remove_file(chat.dir.join("broken"))?;
            // The next one forks at the same place.
            assert_eq!(chat.send("once more")?.answer, "one once more");
            assert_eq!(chat.resumed()?[1], first);
            // And the failed message itself can be taken back.
            chat.rewind(&failed)?;
            assert_eq!(chat.said()?, ["one"]);
            assert_eq!(chat.send("better")?.answer, "one better");
            Ok(())
        },
    )
}

/// Stopped before its first words, the agent has the message all the same, in its own file.
#[test]
fn a_message_after_one_that_was_stopped_at_once_can_be_taken_back() -> io::Result<()> {
    alone(
        "a_message_after_one_that_was_stopped_at_once_can_be_taken_back",
        |chat| {
            // The first one of all leaves no session to go on with.
            chat.hold("hold first")?;
            let better = chat.send("better")?;
            assert_eq!(better.answer, "better");
            let shown = chat.review(&better)?;
            assert!(shown.starts_over());

            chat.hold("hold it")?;
            chat.hold("hold on")?;
            let held = chat.turns()?;
            let two = chat.send("two")?;
            assert_eq!(two.answer, "better hold it hold on two");
            let thread = chat.thread()?.unwrap();
            // Claude knows the stopped ones, and nothing of what went.
            chat.rewind(&two)?;
            let other = chat.send("other")?;
            assert_eq!(other.answer, "better hold it hold on other");
            assert_eq!(chat.resumed()?[1], thread);
            // Also between the two, and where Claude has said nothing since.
            chat.rewind(&held[3])?;
            assert_eq!(chat.said()?, ["hold first", "better", "hold it"]);
            assert_eq!(chat.send("three")?.answer, "better hold it three");
            chat.hold("hold")?;
            chat.hold("hold")?;
            let last = chat.turns()?.pop().unwrap();
            chat.rewind(&last)?;
            assert_eq!(chat.send("four")?.answer, "better hold it three hold four");

            // Past a clear, Claude's file says nothing of what was before the message.
            chat.hold("hold")?;
            chat.hold("hold")?;
            let last = chat.turns()?.pop().unwrap();
            let chats = chat.chats()?;
            let version = chats.chat_context(chat.id)?.version.unwrap();
            chats.clear_chat_context(chat.id, &version, Uuid::new_v4())?;
            chat.send("fresh")?;
            chat.refused(&last, "no record of where Claude was")?;
            Ok(())
        },
    )
}

#[test]
fn a_chat_that_works_waits_or_went_on_stays_as_it_is() -> io::Result<()> {
    alone(
        "a_chat_that_works_waits_or_went_on_stays_as_it_is",
        |chat| {
            let one = chat.send("one")?;
            let two = chat.send("two")?;
            let shown = chat.review(&two)?;
            chat.start("wait")?;
            let db = Connection::open(chat.profile().join("sessions/chats.sqlite3")).unwrap();
            let reached = "SELECT EXISTS(SELECT 1 FROM chat_turn_ends WHERE session=?)";
            // What it said can be stored after the place it reached.
            chat.until(|turn| {
                turn.answer.ends_with("wait")
                    && db
                        .query_row(reached, [turn.session.to_string()], |r| r.get(0))
                        .unwrap()
            })?;
            chat.refused(&two, "Claude is working")?;
            let refused = chat.chats()?.rewind(&shown).unwrap_err().to_string();
            assert!(refused.contains("Claude is working"), "{refused}");
            chat.chats()?.cancel(chat.id)?;
            chat.until(|turn| turn.state != "running")?;
            // Another window sent a message since the question.
            let refused = chat.chats()?.rewind(&shown).unwrap_err().to_string();
            assert!(refused.contains("went on since"), "{refused}");
            assert_eq!(chat.said()?, ["one", "two", "wait"]);
            // A turn the user stopped is a place to go on from too.
            let after = chat.send("after")?;
            chat.rewind(&after)?;
            assert_eq!(chat.send("then")?.answer, "one two wait then");

            let chats = chat.chats()?;
            let queued = chats.queue_add(chat.id, "later".into())?;
            chat.refused(&two, "queued messages")?;
            chats.queue_edit(chat.id, queued.id, queued.revision, None)?;
            chat.review(&two)?;

            // A summary knows what came after the messages before it.
            let summary = chat.send("summarize")?;
            let last = chat.send("last")?;
            chat.refused(&summary, "has summarized")?;
            chat.review(&last)?;
            // The session these two were in was forked before that, and has no summary.
            chat.review(&two)?;
            chat.review(&one)?;
            fs::remove_dir_all(chat.dir.join("kept"))?;
            chat.refused(&last, "no longer has that place")?;
            Ok(())
        },
    )
}

#[test]
fn clearing_a_chat_that_waits_for_its_fork_starts_over() -> io::Result<()> {
    alone(
        "clearing_a_chat_that_waits_for_its_fork_starts_over",
        |chat| {
            let one = chat.send("one")?;
            let two = chat.send("two")?;
            let clear = |version: &str| {
                let chats = chat.chats()?;
                chats.clear_chat_context(chat.id, version, Uuid::new_v4())
            };
            let version = || Ok::<_, io::Error>(chat.chats()?.chat_context(chat.id)?.version);
            chat.rewind(&two)?;
            let shown = version()?.unwrap();
            // Another window's message used the fork meanwhile.
            let again = chat.send("again")?;
            let fork = chat.thread()?;
            assert!(clear(&shown).is_err());
            assert_eq!(chat.thread()?, fork);

            // And one that could not start leaves it, for another last turn.
            chat.rewind(&again)?;
            let shown = version()?.unwrap();
            fs::write(chat.dir.join("broken"), "")?;
            chat.send("failed")?;
            fs::remove_file(chat.dir.join("broken"))?;
            assert!(clear(&shown).is_err());
            assert!(chat.chats()?.pending_fork(chat.id)?.is_some());

            clear(&version()?.unwrap())?;
            assert_eq!(chat.said()?, ["one", "failed"]);
            assert_eq!(version()?, None);
            let fresh = chat.send("fresh")?;
            assert_eq!(fresh.answer, "fresh");
            assert!(chat.resumed()?.is_empty());

            // Back to just after the clear, where there is no context either.
            assert!(chat.review(&fresh)?.starts_over());
            chat.rewind(&fresh)?;
            assert_eq!(version()?, None);
            assert_eq!(chat.send("other")?.answer, "other");
            chat.rewind(&one)?;
            assert!(chat.turns()?.is_empty());
            assert_eq!(version()?, None);
            Ok(())
        },
    )
}

#[test]
fn a_message_that_a_window_kept_is_sent_once() -> io::Result<()> {
    alone("a_message_that_a_window_kept_is_sent_once", |chat| {
        let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
        let draft = Uuid::new_v4();
        let send = || {
            let chats = chat.chats()?.of_draft(vec![draft]);
            chats.send(chat.id, "once", worker)
        };
        assert!(!chat.chats()?.draft_sent(draft)?);
        let turn = send()?;
        chat.until(|turn| !["queued", "running"].contains(&&*turn.state))?;
        assert!(chat.chats()?.draft_sent(draft)?);
        assert_eq!(send().unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(chat.turns()?.len(), 1);

        // Asked in a side chat, which a second try does not make again.
        let asked = Uuid::new_v4();
        let beside = || {
            let chats = chat.chats()?.of_draft(vec![asked]);
            chats.fork_asking(chat.id, turn, Some("And why?".into()))
        };
        beside()?;
        assert_eq!(beside().unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(chat.chats()?.list()?.len(), 2);
        Ok(())
    })
}
