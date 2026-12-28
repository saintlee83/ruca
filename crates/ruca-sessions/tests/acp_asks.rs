//! Turns of Copilot and Gemini that ask over the Agent Client Protocol, and of OpenCode 1 that
//! ask over its server, through the detached worker and the database, with offline stand-ins.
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
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[path = "fixtures/program.rs"]
mod program;

#[path = "asks/gemini.rs"]
mod gemini;
#[path = "asks/opencode.rs"]
mod opencode;
#[path = "asks/retries.rs"]
mod retries;
#[path = "asks/subagent_tree.rs"]
mod subagent_tree;

/// Runs `name` again as a process of its own, whose environment the worker inherits.
fn alone(name: &str, provider: Provider, test: fn(&Chat) -> io::Result<()>) -> io::Result<()> {
    if env::var_os("RUCA_ASKS_FIXTURE").is_some() {
        return test(&Chat::new(provider)?);
    }
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    let (agent, script): (_, &[u8]) = match provider {
        Provider::Gemini if name.starts_with("gemini::") => {
            ("gemini", include_bytes!("fixtures/gemini.py"))
        }
        Provider::Gemini => ("gemini", include_bytes!("fixtures/image-provider.py")),
        Provider::OpenCode => ("opencode", include_bytes!("fixtures/opencode-1.py")),
        _ => ("copilot", include_bytes!("fixtures/copilot.py")),
    };
    let bin = match provider {
        Provider::OpenCode => dir.join("bin"),
        _ => dir.clone(),
    };
    fs::create_dir_all(&bin)?;
    fs::write(bin.join(agent), script)?;
    program::executable(bin.join(agent))?;
    let path = env::join_paths(
        std::iter::once(bin).chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let output = Command::new(env::current_exe()?)
        .env("RUCA_ASKS_FIXTURE", "1")
        .env("HOME", &dir)
        .env("XDG_DATA_HOME", dir.join("data"))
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
    fn new(provider: Provider) -> io::Result<Self> {
        let dir = env::current_dir()?;
        let chats = Store::at(&dir.join("profile"))?.chats()?;
        let id = chats.create(&dir, provider)?;
        chats.set_permission(id, Some("ask"))?;
        Ok(Self { dir, id })
    }

    fn chats(&self) -> io::Result<Chats> {
        Ok(Store::at(&self.dir.join("profile"))?.chats()?.attended())
    }

    fn send(&self, prompt: &str) -> io::Result<()> {
        self.chats()?.send(self.id, prompt, worker()).map(drop)
    }

    fn until<T>(&self, mut ready: impl FnMut(&Chats) -> io::Result<Option<T>>) -> io::Result<T> {
        // macOS checks a new script before its first run, which can take many seconds.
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

    fn waiting(&self, count: usize) -> io::Result<Vec<Ask>> {
        self.until(|chats| {
            let turn = chats.history(self.id, None, 1)?.pop().unwrap();
            assert!(["queued", "running"].contains(&&*turn.state), "{turn:?}");
            Ok(Some(chats.asks(self.id, None)?).filter(|asks| asks.len() == count))
        })
    }

    fn answer(&self, ask: &Ask, answer: &Answer) -> io::Result<bool> {
        self.chats()?.answer_ask(self.id, ask.item, answer)
    }

    fn settled(&self) -> io::Result<Turn> {
        self.until(|chats| {
            let turn = chats.history(self.id, None, 1)?.pop().unwrap();
            Ok((!["queued", "running"].contains(&&*turn.state)).then_some(turn))
        })
    }

    fn lines(&self, name: &str) -> Vec<Value> {
        let text = fs::read_to_string(self.dir.join(name)).unwrap_or_default();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn said(&self) -> io::Result<Vec<String>> {
        let asks = self.chats()?.asks(self.id, Some(1..=u64::MAX >> 1))?;
        assert!(asks.iter().all(|ask| ask.waiting.is_none()));
        Ok(asks.into_iter().map(|ask| ask.said).collect())
    }
}

fn worker() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_ruca-session"))
}

fn rows(ask: &Ask) -> Vec<(&str, &str)> {
    let Some(Wants::Tool(tool)) = &ask.waiting else {
        panic!("{ask:?}")
    };
    let rows = tool.input.iter();
    rows.map(|(key, value)| (key.as_str(), value.as_str()))
        .collect()
}

fn chose(id: impl Into<Value>, option: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id.into(),
        "result":{"outcome":{"outcome":"selected","optionId":option}}})
}

#[test]
fn copilot_waits_for_the_answer_and_goes_on_with_it() -> io::Result<()> {
    alone(
        "copilot_waits_for_the_answer_and_goes_on_with_it",
        Provider::Copilot,
        |f| {
            f.send("command")?;
            let ask = f.waiting(1)?.remove(0);
            // The request left the command out, which the call had told.
            assert_eq!(
                rows(&ask),
                [("command", "rm -r build"), ("tool", "shell-run")]
            );
            assert!(ask.subagent);
            thread::sleep(Duration::from_millis(500));
            assert!(f.lines("replies").is_empty());
            assert!(f.answer(&ask, &Answer::Turn).is_err());
            assert!(f.answer(&ask, &Answer::Once)?);
            assert!(!f.answer(&ask, &Answer::Deny(None))?);
            let turn = f.settled()?;
            assert_eq!((&*turn.state, &*turn.answer), ("completed", "done"));

            f.send("two")?;
            let asks = f.waiting(2)?;
            assert_eq!(
                rows(&asks[0]),
                [
                    ("path", "/w/a.rs"),
                    ("change /w/a.rs", "@@ -1,1 +1,1 @@\n-one\n+two\n")
                ]
            );
            assert!(f.answer(&asks[1], &Answer::Once)?);
            f.until(|_| Ok((f.lines("replies").len() == 2).then_some(())))?;
            assert!(f.answer(&asks[0], &Answer::Deny(None))?);
            assert_eq!(f.settled()?.state, "completed");
            assert_eq!(
                f.lines("replies"),
                [chose(90, "allow"), chose("b", "allow"), chose("a", "deny")]
            );

            f.send("unclear")?;
            assert_eq!(f.settled()?.state, "completed");
            assert_eq!(f.lines("replies")[3], chose(91, "deny"));
            let said = f.said()?;
            assert_eq!(
                said[..3],
                [
                    "You allowed this command",
                    "You denied this file change",
                    "You allowed this web request"
                ]
            );
            assert!(said[3].starts_with("Ruca refused a request from Copilot: "));
            Ok(())
        },
    )
}

#[test]
fn what_is_said_with_a_no_to_copilot_is_the_next_message() -> io::Result<()> {
    alone(
        "what_is_said_with_a_no_to_copilot_is_the_next_message",
        Provider::Copilot,
        |f| {
            f.send("two")?;
            let asks = f.waiting(2)?;
            let chats = f.chats()?;
            chats.queue_add(f.id, "later".into())?;
            for (ask, words) in asks.iter().zip(["Leave a.rs", "Read the wiki"]) {
                assert!(f.answer(ask, &Answer::Deny(Some(words.into())))?);
            }
            assert_eq!(f.settled()?.state, "completed");
            assert_eq!(f.lines("replies"), [chose("a", "deny"), chose("b", "deny")]);
            let queue = chats.queue_list(f.id)?;
            let words: Vec<_> = queue.iter().map(|message| &*message.prompt).collect();
            assert_eq!(words, ["Leave a.rs", "Read the wiki", "later"]);
            assert_eq!(
                chats.queue_upcoming(f.id, 0)?.next.map(|next| next.id),
                Some(queue[0].id)
            );
            assert_eq!(
                f.said()?,
                ["You denied this file change", "You denied this web request"]
            );
            chats.queue_send(f.id, queue[0].id, queue[0].revision, worker())?;
            let turn = f.settled()?;
            assert_eq!((&*turn.prompt, &*turn.state), ("Leave a.rs", "completed"));
            Ok(())
        },
    )
}

#[test]
fn nobody_is_asked_without_the_desktop_or_with_full_access() -> io::Result<()> {
    alone(
        "nobody_is_asked_without_the_desktop_or_with_full_access",
        Provider::Copilot,
        |f| {
            let away = Store::at(&f.dir.join("profile"))?.chats()?;
            away.send(f.id, "command", worker())?;
            assert_eq!(f.settled()?.answer, "done");
            f.chats()?.set_permission(f.id, Some("full-access"))?;
            f.send("command")?;
            assert_eq!(f.settled()?.answer, "done");
            assert_eq!(f.lines("replies"), [chose(90, "deny"), chose(90, "deny")]);
            assert!(f.said()?.is_empty());
            Ok(())
        },
    )
}

#[test]
fn a_copilot_turn_ends_with_its_requests_however_it_ends() -> io::Result<()> {
    alone(
        "a_copilot_turn_ends_with_its_requests_however_it_ends",
        Provider::Copilot,
        |f| {
            f.send("withdrawn")?;
            let ask = f.waiting(1)?.remove(0);
            fs::write(f.dir.join("withdraw"), "")?;
            assert_eq!(f.settled()?.state, "completed");
            assert!(!f.answer(&ask, &Answer::Once)?);
            assert_eq!(
                f.lines("replies"),
                [json!({"jsonrpc":"2.0","id":92,"result":{"outcome":{"outcome":"cancelled"}}})]
            );

            f.send("stop")?;
            let ask = f.waiting(1)?.remove(0);
            f.chats()?.cancel(f.id)?;
            assert_eq!(f.settled()?.state, "interrupted");
            assert!(!f.answer(&ask, &Answer::Once)?);

            for (mode, state) in [("crash", "failed"), ("final", "completed")] {
                f.send(mode)?;
                let ask = f.waiting(1)?.remove(0);
                fs::write(f.dir.join("asked"), "")?;
                assert_eq!(f.settled()?.state, state, "{mode}");
                assert!(!f.answer(&ask, &Answer::Once)?);
                fs::remove_file(f.dir.join("asked"))?;
            }
            assert_eq!(f.said()?, ["Ended without an answer: this read"; 4]);
            assert_eq!(f.lines("replies").len(), 1);
            assert!(!f.dir.join("late").exists());
            Ok(())
        },
    )
}

#[test]
fn gemini_asks_in_a_turn_with_pictures() -> io::Result<()> {
    alone(
        "gemini_asks_in_a_turn_with_pictures",
        Provider::Gemini,
        |f| {
            let mut png = vec![];
            image::ImageEncoder::write_image(
                image::codecs::png::PngEncoder::new(&mut png),
                &[240, 20, 40],
                1,
                1,
                image::ExtendedColorType::Rgb8,
            )
            .map_err(io::Error::other)?;
            let chats = f.chats()?;
            let picture = chats
                .attachment_start(f.id, "a.png", png.len() as u64, None)?
                .id;
            chats.attachment_append(f.id, picture, 0, &png)?;
            chats.attachment_commit(f.id, picture)?;
            for (answer, option) in [(Answer::Once, "once"), (Answer::Deny(None), "reject")] {
                chats.send_with_images(f.id, "approval:desk", worker(), &[picture])?;
                let ask = f.waiting(1)?.remove(0);
                assert_eq!(rows(&ask), [("private", "DO_NOT_EXPOSE_TOOL_INPUT")]);
                assert!(f.answer(&ask, &answer)?);
                let turn = f.settled()?;
                assert_eq!(
                    (&*turn.state, &*turn.answer),
                    ("completed", "fixture reply")
                );
                assert_eq!(
                    f.lines("decisions.jsonl").last(),
                    Some(&json!({"outcome":"selected","optionId":option}))
                );
            }
            // The stand-in also asks for another session, and without any option.
            let said = f.said()?;
            assert_eq!(said.len(), 6);
            assert!(said[0].contains("Gemini") && said[0].contains("another session"));
            assert_eq!(
                (&*said[1], &*said[4]),
                ("You allowed this read", "You denied this read")
            );
            Ok(())
        },
    )
}
