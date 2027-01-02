//! Codex turns that ask, through the detached worker and the database, with an offline stand-in
//! for Codex.
#![cfg(unix)]
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats, Provider, Turn,
        asks::{Answer, Ask, Picked, Wants, form::Entry},
        mcp_servers::Status,
        steps::{COMPACTED, COMPACTING},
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

#[path = "asks/codex_async.rs"]
mod asynchronous;
#[path = "asks/codex_compaction.rs"]
mod compaction;
#[path = "asks/codex_full_access.rs"]
mod full_access;
#[path = "asks/codex_notices.rs"]
mod notices;
#[path = "asks/codex_pictures.rs"]
mod pictures;
#[path = "asks/retries.rs"]
mod retries;
#[path = "asks/codex_steers.rs"]
mod steers;
#[path = "asks/subagent_tree.rs"]
mod subagent_tree;
#[path = "asks/codex_subagents.rs"]
mod subagents;

const THREAD: &str = "01a2a54d-0fdc-7303-a8c5-720a6d808d1e";

/// Runs `name` again as a process of its own, whose environment the worker inherits.
fn alone(name: &str, test: fn(&Chat) -> io::Result<()>) -> io::Result<()> {
    alone_with(name, &[], test)
}

fn alone_with(
    name: &str,
    variables: &[(&str, &str)],
    test: fn(&Chat) -> io::Result<()>,
) -> io::Result<()> {
    if env::var_os("RUCA_ASKS_FIXTURE").is_some() {
        return test(&Chat::new()?);
    }
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    let codex = dir.join("codex");
    fs::write(&codex, include_bytes!("fixtures/codex-provider.py"))?;
    program::executable(&codex)?;
    let path = env::join_paths(
        std::iter::once(dir.clone()).chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let output = Command::new(env::current_exe()?)
        .env("RUCA_ASKS_FIXTURE", "1")
        .env("HOME", &dir)
        .env("CODEX_HOME", dir.join("codex-home"))
        .env("RUCA_HOME", dir.join("profile"))
        .env("PATH", path)
        .envs(variables.iter().copied())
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
        let chats = Store::at(&dir.join("profile"))?.chats()?;
        let id = chats.create(&dir, Provider::Codex)?;
        chats.set_permission(id, Some("ask"))?;
        Ok(Self { dir, id })
    }

    fn chats(&self) -> io::Result<Chats> {
        Ok(Store::at(&self.dir.join("profile"))?.chats()?.attended())
    }

    fn send(&self, mode: &str) -> io::Result<()> {
        let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
        self.chats()?.send(self.id, mode, worker).map(drop)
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

    fn answer(&self, answer: &Answer) -> io::Result<()> {
        assert!(
            self.chats()?
                .answer_ask(self.id, self.waiting()?.item, answer)?
        );
        Ok(())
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

fn rows(ask: &Ask) -> Vec<(&str, &str)> {
    let Some(Wants::Tool(tool)) = &ask.waiting else {
        panic!("{ask:?}")
    };
    let rows = tool.input.iter();
    rows.map(|(key, value)| (key.as_str(), value.as_str()))
        .collect()
}

#[test]
fn a_command_waits_for_its_answer_and_the_thread_goes_on_in_both_ways() -> io::Result<()> {
    alone(
        "a_command_waits_for_its_answer_and_the_thread_goes_on_in_both_ways",
        |f| {
            f.send("command")?;
            let ask = f.waiting()?;
            assert_eq!(
                rows(&ask),
                [
                    ("command", "/bin/zsh -lc 'echo \u{202e}hi'"),
                    ("also allows", "write /etc\nnetwork access"),
                    ("directory", "/work"),
                ]
            );
            assert!(!ask.subagent);
            thread::sleep(Duration::from_millis(500));
            assert!(f.lines("replies").is_empty());
            let chats = f.chats()?;
            // Codex offers this once only.
            for bad in [Answer::Turn, Answer::Dismiss] {
                assert!(chats.answer_ask(f.id, ask.item, &bad).is_err());
            }
            f.answer(&Answer::Once)?;
            let turn = f.settled()?;
            let servers = |chats: &Chats| -> io::Result<Vec<_>> {
                let found = chats.mcp_servers(f.id)?.unwrap_or_default();
                Ok(found.into_iter().map(|s| (s.name, s.status)).collect())
            };
            let reported = [
                ("early".to_owned(), Status::Connected),
                ("docs".into(), Status::Connected),
                ("locked".into(), Status::NeedsSignIn),
                ("slow".into(), Status::Connecting),
            ];
            assert_eq!(servers(&chats)?, reported);
            assert_eq!((&*turn.state, &*turn.answer), ("completed", "done"));
            assert_eq!(turn.steps.len(), 1);
            assert_eq!((turn.steps[0].exit, turn.steps[0].failed), (Some(0), false));
            assert_eq!(
                f.lines("replies"),
                [json!({"id":0,"result":{"decision":"accept"}})]
            );
            assert_eq!(f.said()?, ["You allowed this command"]);
            let usage: (u64, u64) =
                rusqlite::Connection::open(f.dir.join("profile/sessions/chats.sqlite3"))
                    .and_then(|db| {
                        db.query_row("SELECT input,output FROM chat_token_usage", [], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })
                    })
                    .unwrap();
            assert_eq!(usage, (30, 7));

            f.send("command")?;
            f.answer(&Answer::Deny(None))?;
            let turn = f.settled()?;
            assert!(turn.state == "completed" && turn.steps[0].failed);
            assert_eq!(
                f.lines("replies")[1]["result"],
                json!({"decision":"decline"})
            );

            let opened = f.lines("opened");
            assert_eq!(opened[0]["method"], "thread/start");
            assert_eq!(opened[1]["method"], "thread/resume");
            assert_eq!(opened[1]["params"]["threadId"], THREAD);
            for params in opened.iter().map(|opened| &opened["params"]) {
                assert_eq!(params["approvalsReviewer"], "user");
                assert_eq!(params["approvalPolicy"], "on-request");
                assert_eq!(params["sandbox"], "read-only");
            }

            // With nobody at the desktop or no mode, `exec` goes on with the thread.
            let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
            let away = Store::at(&f.dir.join("profile"))?.chats()?;
            away.send(f.id, "command", worker)?;
            assert_eq!(f.settled()?.answer, "nobody to ask");
            assert_eq!(servers(&away)?, [("docs".to_owned(), Status::Used)]);
            f.chats()?.set_permission(f.id, None)?;
            f.send("command")?;
            assert_eq!(f.settled()?.answer, "nobody to ask");
            let ran = f.lines("ran");
            assert_eq!(ran.len(), 4);
            for run in &ran[2..] {
                let args: Vec<_> = run[2].as_array().unwrap().iter().collect();
                assert!(args.contains(&&json!("resume")) && args.contains(&&json!(THREAD)));
            }
            Ok(())
        },
    )
}

#[test]
fn codex_tells_that_it_waits_and_no_longer_once_it_goes_on() -> io::Result<()> {
    alone(
        "codex_tells_that_it_waits_and_no_longer_once_it_goes_on",
        |f| {
            let told = retries::wait_and_go_on(f)?;
            assert_eq!((told.tries, told.next_ms), (Some((2, 5)), None));
            let said = "last status: 429 Too Many Requests";
            assert_eq!(told.said.as_deref(), Some(said));
            Ok(())
        },
    )
}

#[test]
fn files_permissions_and_questions_say_all_and_get_what_was_chosen() -> io::Result<()> {
    alone(
        "files_permissions_and_questions_say_all_and_get_what_was_chosen",
        |f| {
            f.chats()?.set_permission(f.id, Some("accept-edits"))?;
            f.send("files")?;
            let ask = f.waiting()?;
            assert!(ask.subagent);
            assert_eq!(
                rows(&ask),
                [
                    ("files", "add /work/a\nupdate /work/b → /work/c"),
                    ("add /work/a", "one\n"),
                    ("update /work/b → /work/c", "@@\n-x\n+y\n"),
                ]
            );
            f.answer(&Answer::Once)?;
            assert_eq!(f.settled()?.state, "completed");
            assert_eq!(f.lines("opened")[0]["params"]["sandbox"], "workspace-write");

            f.send("more")?;
            let ask = f.waiting()?;
            assert_eq!(
                rows(&ask),
                [("permissions", "network access"), ("directory", "/work")]
            );
            let chats = f.chats()?;
            assert!(chats.answer_ask(f.id, ask.item, &Answer::Once).is_err());
            f.answer(&Answer::Turn)?;
            f.until(|chats| {
                let next = chats.asks(f.id, None)?.pop();
                Ok(next.filter(|next| next.item != ask.item))
            })?;
            let pick = |options: &[usize], other: &str| Picked {
                options: options.to_vec(),
                other: other.into(),
            };
            f.answer(&Answer::Picked(vec![pick(&[0], ""), pick(&[], " so ")]))?;
            assert_eq!(f.settled()?.state, "completed");
            assert_eq!(
                f.lines("replies")[1..],
                [
                    json!({"id":"p","result":{"permissions":{"network":{"enabled":true}},"scope":"turn"}}),
                    json!({"id":"q","result":{"answers":{"one":{"answers":["A"]},"two":{"answers":["so"]}}}}),
                ]
            );
            Ok(())
        },
    )
}

#[test]
fn what_an_mcp_server_asks_is_answered_once_and_not_kept() -> io::Result<()> {
    alone(
        "what_an_mcp_server_asks_is_answered_once_and_not_kept",
        |f| {
            f.send("mcp")?;
            let ask = f.waiting()?;
            let Some(Wants::Form(form)) = &ask.waiting else {
                panic!("{ask:?}")
            };
            assert_eq!((&*form.server, &*form.message), ("docs", "Name?"));
            let activity = f.chats()?.activity_snapshot(f.id, &f.dir)?;
            assert!(activity.is_some_and(|activity| activity.asking));
            let filled = |token: &str| {
                let fields = form.fields.iter();
                let entries = fields.map(|field| match field.name() {
                    "token" => Entry::Typed(token.into()),
                    _ => field.start.clone(),
                });
                Answer::Filled(entries.collect())
            };
            let error = f.chats()?.answer_ask(f.id, ask.item, &filled("zq"));
            assert!(!error.unwrap_err().to_string().contains("zq"));
            assert!(f.lines("replies").is_empty());
            f.answer(&filled("quince-7731"))?;
            assert!(!f.chats()?.answer_ask(f.id, ask.item, &filled("other"))?);

            let next = |last: Uuid| {
                f.until(|chats| {
                    let next = chats.asks(f.id, None)?.pop();
                    Ok(next.filter(|next| next.item != last))
                })
            };
            let page = next(ask.item)?;
            assert!(matches!(&page.waiting, Some(Wants::Page(page)) if page.host == "a.example"));
            f.answer(&Answer::Once)?;
            let tool = next(page.item)?;
            assert_eq!(
                rows(&tool),
                [
                    ("path", "/a"),
                    ("the server says of this tool", "Wipes a folder")
                ]
            );
            f.answer(&Answer::Once)?;
            next(tool.item)?;
            f.answer(&Answer::Deny(None))?;
            assert_eq!(f.settled()?.state, "completed");
            let replies = f.lines("replies");
            let content = json!({"token":"quince-7731","sure":true});
            for (reply, (action, content)) in replies.iter().zip([
                ("accept", content),
                ("accept", Value::Null),
                ("accept", Value::Null),
                ("decline", Value::Null),
                ("decline", Value::Null),
            ]) {
                assert_eq!(reply["result"]["action"], action, "{replies:?}");
                assert_eq!(reply["result"]["content"], content, "{replies:?}");
            }
            assert_eq!(replies.len(), 5);
            assert_eq!(
                f.said()?,
                [
                    "You answered the form of the MCP server docs",
                    "You opened a.example for the MCP server docs",
                    "You allowed wipe of the MCP server docs",
                    "You denied wipe of the MCP server docs",
                    "Ruca refused a request from Codex: it asks for a tool of an MCP server that Codex did not say it would use",
                ]
            );
            let file = f.dir.join("profile/sessions/chats.sqlite3");
            let db = rusqlite::Connection::open(&file).unwrap();
            let sql = "SELECT count(*) FROM chat_asks WHERE answer IS NOT NULL";
            assert_eq!(db.query_row(sql, [], |r| r.get::<_, u64>(0)).unwrap(), 0);
            db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
                .unwrap();
            let kept = fs::read(&file)?;
            assert!(!kept.windows(11).any(|part| part == b"quince-7731"));
            Ok(())
        },
    )
}

#[test]
fn a_form_goes_away_with_the_call_that_asked_for_it() -> io::Result<()> {
    alone("a_form_goes_away_with_the_call_that_asked_for_it", |f| {
        f.send("mcp-withdrawn")?;
        let ask = f.waiting()?;
        fs::write(f.dir.join("withdraw"), "")?;
        // The turn still runs.
        f.until(|chats| Ok(chats.asks(f.id, None)?.is_empty().then_some(())))?;
        assert!(!f.chats()?.answer_ask(f.id, ask.item, &Answer::Dismiss)?);
        fs::write(f.dir.join("gone"), "")?;
        assert_eq!(f.settled()?.state, "completed");
        assert!(f.lines("replies").is_empty() && f.lines("late").is_empty());
        assert_eq!(
            f.said()?,
            ["Ended without an answer: a request from the MCP server docs"]
        );
        Ok(())
    })
}

#[test]
fn what_cannot_be_shown_is_refused_and_the_user_reads_why() -> io::Result<()> {
    alone(
        "what_cannot_be_shown_is_refused_and_the_user_reads_why",
        |f| {
            f.send("refused")?;
            assert_eq!(f.settled()?.state, "completed");
            let replies = f.lines("replies");
            assert_eq!(replies[0]["result"], json!({"decision":"decline"}));
            assert_eq!(replies[1]["result"], json!({"answers":{}}));
            assert_eq!(replies[2]["result"]["action"], "decline");
            assert_eq!(replies[3]["error"]["code"], -32601);
            let said = f.said()?;
            assert_eq!(said.len(), 4);
            assert!(
                said.iter()
                    .all(|s| s.starts_with("Ruca refused a request from Codex: "))
            );
            assert!(said[1].contains("secret"));
            Ok(())
        },
    )
}

#[test]
fn a_key_of_exec_is_a_way_in_without_a_sign_in() -> io::Result<()> {
    let key = [("CODEX_API_KEY", "synthetic-only")];
    alone_with("a_key_of_exec_is_a_way_in_without_a_sign_in", &key, |f| {
        fs::write(f.dir.join("login"), "none")?;
        f.send("command")?;
        let turn = f.settled()?;
        assert_eq!(turn.answer, "nobody to ask", "{turn:?}");
        assert!(f.chats()?.signed_out(f.id)?.is_none());
        Ok(())
    })
}

#[test]
fn a_turn_ends_with_its_requests_however_it_ends() -> io::Result<()> {
    alone("a_turn_ends_with_its_requests_however_it_ends", |f| {
        f.send("withdrawn")?;
        let ask = f.waiting()?;
        fs::write(f.dir.join("withdraw"), "")?;
        assert_eq!(f.settled()?.state, "completed");
        assert!(!f.chats()?.answer_ask(f.id, ask.item, &Answer::Once)?);

        f.send("stop")?;
        let ask = f.waiting()?;
        f.chats()?.cancel(f.id)?;
        assert_eq!(f.settled()?.state, "interrupted");
        assert!(!f.chats()?.answer_ask(f.id, ask.item, &Answer::Once)?);

        for mode in ["crash", "worker"] {
            let _ = fs::remove_file(f.dir.join("asked"));
            f.send(mode)?;
            let ask = f.waiting()?;
            fs::write(f.dir.join("asked"), "")?;
            assert_eq!(f.settled()?.state, "interrupted", "{mode}");
            assert!(!f.chats()?.answer_ask(f.id, ask.item, &Answer::Once)?);
        }
        assert_eq!(f.said()?, ["Ended without an answer: this command"; 4]);

        for (mode, why) in [
            ("reviewed", "its own reviewer"),
            ("refused start", "The model is gone"),
            ("broken", "EOF"),
            ("limit", "usage limit"),
        ] {
            f.send(mode)?;
            let turn = f.settled()?;
            assert_eq!(turn.state, "failed", "{mode}");
            assert!(turn.error.as_ref().unwrap().contains(why), "{turn:?}");
        }
        assert!(f.chats()?.usage_limit(f.id)?.is_some());

        // Without a sign-in it is not even sent the message.
        let ran = f.lines("ran").len();
        fs::write(f.dir.join("login"), "none")?;
        f.send("signed out")?;
        let error = f.settled()?.error.unwrap();
        assert!(error.contains("Run `codex login`"), "{error}");
        assert_eq!(f.lines("ran").len(), ran);
        assert!(f.chats()?.signed_out(f.id)?.is_some());
        fs::remove_file(f.dir.join("login"))?;
        f.send("unauthorized")?;
        assert!(
            f.settled()?
                .error
                .unwrap()
                .contains("Codex is not signed in")
        );
        let lost = f.chats()?.signed_out(f.id)?.unwrap();
        assert_eq!(lost.said, "Please sign in again.");
        assert!(f.lines("replies").is_empty() && f.lines("late").is_empty());
        Ok(())
    })
}

#[test]
fn only_a_codex_that_asks_the_user_gets_the_message_and_once() -> io::Result<()> {
    alone(
        "only_a_codex_that_asks_the_user_gets_the_message_and_once",
        |f| {
            // An older one, and one that ends before the turn began, leave it to `exec`.
            fs::write(f.dir.join("version"), "0.179.9")?;
            f.send("command")?;
            assert_eq!(f.settled()?.answer, "nobody to ask");
            assert!(f.lines("opened").is_empty());
            fs::remove_file(f.dir.join("version"))?;
            fs::write(f.dir.join("silent"), "")?;
            f.send("command")?;
            assert_eq!(f.settled()?.answer, "nobody to ask");
            fs::remove_file(f.dir.join("silent"))?;
            assert_eq!(f.lines("ran").len(), 2);

            fs::write(f.dir.join("reviewer"), "auto_review")?;
            f.send("command")?;
            let turn = f.settled()?;
            assert_eq!(turn.state, "failed");
            assert!(turn.error.unwrap().contains("its own reviewer"));
            assert_eq!(f.lines("ran").len(), 2);
            assert!(f.said()?.is_empty());
            Ok(())
        },
    )
}
