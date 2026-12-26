//! OpenCode 1 over its server.
use super::{subagent_tree::tree, *};
use std::{
    io::{Read, Write},
    net::TcpStream,
};

const ENDED: &str = "OpenCode ended its turn, as it does when a question is dismissed";
const RECORDING: &str = include_str!("../fixtures/opencode-run-1.19.6.jsonl");

fn opencode(name: &str, test: fn(&Chat) -> io::Result<()>) -> io::Result<()> {
    alone(&format!("opencode::{name}"), Provider::OpenCode, test)
}

fn start(f: &Chat) -> io::Result<()> {
    fs::write(f.dir.join("recording"), RECORDING)
}

fn alive(pid: &str) -> bool {
    let known = Command::new("kill").args(["-0", pid.trim()]).output();
    known.unwrap().status.success()
}

fn gone(f: &Chat, name: &str) -> io::Result<()> {
    let pid = fs::read_to_string(f.dir.join(name))?;
    f.until(|_| Ok((!alive(&pid)).then_some(())))
}

fn denied(id: &str) -> Value {
    json!([id, {"reply":"reject","message":"The user denied this action."}])
}

#[test]
fn a_turn_over_the_server_reads_like_any_other() -> io::Result<()> {
    opencode("a_turn_over_the_server_reads_like_any_other", |f| {
        start(f)?;
        // The composer has no permission mode for OpenCode, so a stored one changes nothing.
        f.chats()?.set_permission(f.id, Some("full-access"))?;
        let read = |f: &Chat| -> io::Result<_> {
            let turn = f.settled()?;
            assert_eq!(turn.state, "completed", "{turn:?}");
            let steps = serde_json::to_value(&turn.steps)?;
            let context = f.chats()?.context_usage(f.id)?;
            Ok((turn.answer, steps, context))
        };
        f.send("First question.")?;
        let served = read(f)?;
        assert_eq!(served.0, "Let me look. \nlocal answer");
        assert_eq!(served.2.map(|context| context.window), Some(100000));
        f.chats()?
            .options(f.id, Some(Some("local/m1".into())), None)?;
        f.send("continue")?;
        assert_eq!(read(f)?, served);
        // The same chat from elsewhere.
        let away = Store::at(&f.dir.join("profile"))?.chats()?;
        away.send(f.id, "continue", worker())?;
        assert_eq!(read(f)?, served);

        f.send("fail")?;
        assert_eq!(f.settled()?.error.as_deref(), Some("fixture failure"));
        fs::write(f.dir.join("missing"), "")?;
        f.send("continue")?;
        assert_eq!(
            f.settled()?.error.as_deref(),
            Some("saved OpenCode session is unavailable")
        );

        assert_eq!(f.lines("created").len(), 1);
        assert_eq!(f.lines("created")[0], json!({}));
        let sent = f.lines("sent");
        assert_eq!(sent.len(), 3);
        assert!(sent[0]["model"].is_null());
        assert_eq!(
            sent[1],
            json!({"parts":[{"type":"text","text":"continue"}],
                "tools":{"plan_enter":false,"plan_exit":false},
                "model":{"providerID":"local","modelID":"m1"}})
        );
        let programs = f.lines("asked");
        let count = |first: &str| programs.iter().filter(|args| args[0] == first).count();
        assert_eq!((count("serve"), count("run")), (4, 1));

        // An older server speaks another way.
        fs::remove_file(f.dir.join("missing"))?;
        fs::write(f.dir.join("version"), "1.3.17")?;
        f.send("continue")?;
        assert_eq!(read(f)?, served);
        let programs = f.lines("asked");
        let served_last = programs
            .iter()
            .rfind(|args| args[0] == "serve" || args[0] == "run");
        assert_eq!(served_last.unwrap()[0], "run");
        Ok(())
    })
}

#[test]
fn it_waits_for_the_answer_and_goes_on_with_it() -> io::Result<()> {
    opencode("it_waits_for_the_answer_and_goes_on_with_it", |f| {
        start(f)?;
        f.send("command")?;
        let ask = f.waiting(1)?.remove(0);
        assert_eq!(
            rows(&ask),
            [("command", "rm -r build"), ("workdir", "/w")],
            "the call was told after the request"
        );
        assert!(!ask.subagent);

        // Another program does not know the password.
        let address = fs::read_to_string(f.dir.join("address"))?;
        let mut other = TcpStream::connect(address.strip_prefix("http://").unwrap())?;
        let body = r#"{"reply":"once"}"#;
        write!(
            other,
            "POST /permission/per_1/reply HTTP/1.1\r\nhost: a\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )?;
        let mut said = [0; 12];
        other.read_exact(&mut said)?;
        assert_eq!(&said, b"HTTP/1.1 401");

        thread::sleep(Duration::from_millis(500));
        assert!(f.lines("replies").is_empty());
        assert!(f.answer(&ask, &Answer::Turn).is_err());
        assert!(f.answer(&ask, &Answer::Once)?);
        assert!(!f.answer(&ask, &Answer::Deny(None))?);
        let turn = f.settled()?;
        assert_eq!((&*turn.state, &*turn.answer), ("completed", "done"));

        f.send("command")?;
        let ask = f.waiting(1)?.remove(0);
        assert!(f.answer(&ask, &Answer::Deny(None))?);
        assert_eq!(f.settled()?.answer, "done");

        // OpenCode goes on with what the user wants instead.
        f.send("command")?;
        let ask = f.waiting(1)?.remove(0);
        assert!(f.answer(&ask, &Answer::Deny(Some("Keep the logs".into())))?);
        assert_eq!(f.settled()?.answer, "done");

        f.send("subagent")?;
        let ask = f.waiting(1)?.remove(0);
        assert!(ask.subagent);
        assert_eq!(rows(&ask), [("url", "http://a.test/")]);
        assert!(f.answer(&ask, &Answer::Once)?);
        assert_eq!(f.settled()?.answer, "done");
        assert_eq!(
            f.lines("replies"),
            [
                json!(["per_1", {"reply":"once"}]),
                denied("per_1"),
                json!(["per_1", {"reply":"reject","message":"Keep the logs"}]),
                json!(["per_1", {"reply":"once"}])
            ]
        );
        assert_eq!(
            f.said()?,
            [
                "You allowed this command",
                "You denied this command",
                "You denied this command: Keep the logs",
                "You allowed this web request"
            ]
        );
        Ok(())
    })
}

#[test]
fn two_requests_wait_at_once() -> io::Result<()> {
    opencode("two_requests_wait_at_once", |f| {
        start(f)?;
        f.send("two")?;
        let asks = f.waiting(2)?;
        assert_eq!(
            rows(&asks[0]),
            [
                ("filePath", "/w/a"),
                ("change /w/a", "@@ -1,1 +1,1 @@\n-one\n+two\n")
            ]
        );
        assert_eq!(
            rows(&asks[1]),
            [("command", "ls /out"), ("access to", "/out/*")]
        );
        assert!(f.answer(&asks[1], &Answer::Once)?);
        f.until(|_| Ok((f.lines("replies").len() == 1).then_some(())))?;
        assert!(f.answer(&asks[0], &Answer::Once)?);
        assert_eq!(f.settled()?.answer, "done");

        // OpenCode withdraws the other one and ends its turn.
        f.send("two")?;
        let asks = f.waiting(2)?;
        assert!(f.answer(&asks[0], &Answer::Deny(Some("Not that file".into())))?);
        let turn = f.settled()?;
        assert_eq!((&*turn.state, turn.error), ("completed", None));
        assert!(!f.answer(&asks[1], &Answer::Once)?);
        assert_eq!(f.lines("replies").len(), 3);
        assert_eq!(f.lines("replies")[2][1]["message"], "Not that file");
        let said = f.said()?;
        assert_eq!(
            said[3],
            "Ended without an answer: access outside the project"
        );
        assert!(said[4].starts_with(ENDED), "{said:?}");
        assert_eq!(said.len(), 5);
        Ok(())
    })
}

#[test]
fn its_questions_wait_for_the_answers() -> io::Result<()> {
    opencode("its_questions_wait_for_the_answers", |f| {
        start(f)?;
        f.send("question")?;
        let ask = f.waiting(1)?.remove(0);
        let Some(Wants::Questions(asked)) = &ask.waiting else {
            panic!("{ask:?}")
        };
        let shown = asked
            .iter()
            .map(|q| (&*q.text, q.many, q.other, q.options.len()));
        let shown: Vec<_> = shown.collect();
        assert_eq!(
            shown,
            [
                ("Which?", false, true, 2),
                ("What else?", true, true, 2),
                ("Why?", false, true, 0)
            ]
        );
        assert_eq!(
            asked[0].options[0].description.as_deref(),
            Some("The first")
        );
        let pick = |options: &[usize], other: &str| Picked {
            options: options.to_vec(),
            other: other.into(),
        };
        let picked = vec![pick(&[0], ""), pick(&[0, 1], " a demo "), pick(&[], "")];
        assert!(f.answer(&ask, &Answer::Picked(picked))?);
        assert_eq!(f.settled()?.answer, "done");
        let reply = json!(["que_1", {"answers":[["One"],["One","Two","a demo"],[]]}]);
        assert_eq!(f.lines("replies"), [reply]);
        assert_eq!(f.said()?.len(), 1);

        // A question stays when a request beside it is denied, and the turn goes on after both.
        f.send("both")?;
        let asks = f.waiting(2)?;
        assert!(f.answer(&asks[0], &Answer::Deny(Some("No".into())))?);
        f.until(|_| Ok((f.lines("replies").len() == 2).then_some(())))?;
        thread::sleep(Duration::from_millis(500));
        let picked = vec![pick(&[], "Neither"), pick(&[], ""), pick(&[], "")];
        assert!(f.answer(&asks[1], &Answer::Picked(picked))?);
        assert_eq!(f.settled()?.answer, "done");
        assert_eq!(f.said()?.len(), 3);

        f.send("question")?;
        let ask = f.waiting(1)?.remove(0);
        assert!(f.answer(&ask, &Answer::Dismiss)?);
        let turn = f.settled()?;
        assert_eq!((&*turn.state, &*turn.answer), ("completed", ""));
        let said = f.said()?;
        assert_eq!(said[3], "You dismissed: Which? · What else? · Why?");
        assert!(said[4].starts_with(ENDED), "{said:?}");
        Ok(())
    })
}

#[test]
fn what_cannot_be_shown_is_refused() -> io::Result<()> {
    opencode("what_cannot_be_shown_is_refused", |f| {
        start(f)?;
        f.send("unclear")?;
        assert_eq!(f.settled()?.state, "completed");
        let replies = f.lines("replies");
        assert_eq!(replies.len(), 3);
        for (reply, id) in replies.iter().zip(["per_1", "per_2"]) {
            assert_eq!(
                (&reply[0], &reply[1]["reply"]),
                (&id.into(), &"reject".into())
            );
            assert!(reply[1]["message"].is_string());
        }
        assert_eq!(replies[2][0], "que_1");
        let mut said = f.said()?;
        assert_eq!(said.len(), 4);
        assert!(said.pop().unwrap().starts_with(ENDED));
        for said in said {
            assert!(said.starts_with("Ruca refused a request from OpenCode: "));
        }

        f.send("unanswerable")?;
        let turn = f.settled()?;
        assert_eq!(turn.state, "failed");
        assert!(turn.error.unwrap().contains("does not know"));

        f.send("stranger")?;
        let ask = f.waiting(1)?.remove(0);
        fs::write(f.dir.join("go"), "")?;
        let turn = f.settled()?;
        assert!(turn.error.unwrap().starts_with("Something other than you"));
        assert!(!f.answer(&ask, &Answer::Once)?);
        assert_eq!(f.lines("aborts").len(), 2);
        gone(f, "pid")
    })
}

#[test]
fn a_turn_ends_with_its_requests_and_its_server() -> io::Result<()> {
    opencode("a_turn_ends_with_its_requests_and_its_server", |f| {
        start(f)?;
        for (mode, state) in [
            ("withdrawn", "completed"),
            ("crash", "failed"),
            ("final", "completed"),
        ] {
            f.send(mode)?;
            let asks = f.waiting(if mode == "final" { 2 } else { 1 })?;
            fs::write(f.dir.join("go"), "")?;
            assert_eq!(f.settled()?.state, state, "{mode}");
            for ask in asks {
                assert!(!f.answer(&ask, &Answer::Once)?);
            }
            fs::remove_file(f.dir.join("go"))?;
            gone(f, "pid")?;
        }

        f.send("stop")?;
        let asks = f.waiting(2)?;
        let shell = fs::read_to_string(f.dir.join("shell"))?;
        assert!(alive(&shell));
        f.chats()?.cancel(f.id)?;
        assert_eq!(f.settled()?.state, "interrupted");
        assert!(!f.answer(&asks[0], &Answer::Once)?);
        assert!(!f.answer(&asks[1], &Answer::Dismiss)?);
        gone(f, "shell")?;
        gone(f, "pid")?;

        // The turn's own process dies, once the worker has had time to see the command.
        f.send("stop")?;
        f.waiting(2)?;
        thread::sleep(Duration::from_secs(2));
        let pid = fs::read_to_string(f.dir.join("pid"))?;
        let parent = Command::new("ps")
            .args(["-o", "ppid=", "-p", pid.trim()])
            .output()?;
        let parent = String::from_utf8_lossy(&parent.stdout).trim().to_owned();
        assert!(
            Command::new("kill")
                .args(["-9", &parent])
                .status()?
                .success()
        );
        assert_eq!(f.settled()?.state, "interrupted");
        gone(f, "pid")?;
        gone(f, "shell")?;
        assert!(f.lines("replies").is_empty());
        let (read, which) = (
            "Ended without an answer: this read",
            "Ended without an answer: Which?",
        );
        assert_eq!(
            f.said()?,
            [read, read, read, which, read, which, read, which]
        );
        Ok(())
    })
}

#[test]
fn subagents_show_what_they_do_and_one_is_stopped_alone() -> io::Result<()> {
    opencode(
        "subagents_show_what_they_do_and_one_is_stopped_alone",
        |f| {
            start(f)?;
            fs::write(f.dir.join("busy"), "")?;
            f.send("agents")?;
            let ask = f.waiting(1)?.remove(0);
            assert!(ask.subagent);
            let working = f.chats()?.history(f.id, None, 1)?.pop().unwrap();
            assert_eq!(
                tree(&working.steps),
                [
                    "Look: Working, 2 calls, 110 tokens",
                    "  a first",
                    "  Ran make a",
                    "  Dig: Completed, 1 calls, 110 tokens = Dug",
                    "    c first",
                    "    Ran make c",
                    "Fetch: Working, 1 calls, 110 tokens",
                    "  b first",
                    "  Ran make b",
                ]
            );
            assert_eq!(
                working.steps[0].agent.as_ref().unwrap().prompt.text,
                "Look well"
            );
            let chats = f.chats()?;
            // Both have the same id from the model's server, in two sessions.
            let look = working.steps[0].agent.as_ref().unwrap();
            let dig = look.steps[2].id.as_deref().unwrap();
            let fetch = working.steps[1].id.as_deref().unwrap();
            assert!(!chats.stop_subagent(f.id, working.session, dig)?);
            assert!(chats.stop_subagent(f.id, working.session, fetch)?);
            let refused = f.until(|chats| {
                let stops = chats.subagent_stops(f.id)?.unwrap();
                Ok(stops.asked.get(fetch).cloned().flatten())
            })?;
            assert!(refused.starts_with("OpenCode did not stop it."));
            fs::remove_file(f.dir.join("busy"))?;
            assert!(chats.stop_subagent(f.id, working.session, fetch)?);
            // Its request goes with it. The turn and the other one go on.
            f.until(|chats| Ok(chats.asks(f.id, None)?.is_empty().then_some(())))?;
            assert!(!f.answer(&ask, &Answer::Once)?);
            let turn = f.until(|chats| {
                let turn = chats.history(f.id, None, 1)?.pop().unwrap();
                let late = tree(&turn.steps).iter().any(|line| line.contains("a.test"));
                Ok(late.then_some(turn))
            })?;
            assert_eq!(turn.state, "running");
            assert_eq!(
                tree(&turn.steps)[6..],
                [
                    "Fetch: Stopped, 2 calls, 110 tokens",
                    "  b first",
                    "  Ran make b",
                    "  Fetched http://a.test/",
                ]
            );
            assert!(tree(&turn.steps)[0].starts_with("Look: Working"));
            assert_eq!(f.lines("aborts"), ["ses_b", "ses_b"]);
            fs::write(f.dir.join("go"), "")?;
            let turn = f.settled()?;
            assert_eq!((&*turn.state, &*turn.answer), ("completed", "done"));
            let told = tree(&turn.steps);
            assert_eq!(told[0], "Look: Completed, 2 calls, 110 tokens = Seen");
            assert_eq!(told[10], "Later: Completed, 1 calls, 110 tokens = Late");
            assert_eq!(told.len(), 13);
            assert!(turn.steps.iter().all(|step| step.ended_ms.is_some()));
            assert!(f.lines("replies").is_empty());
            Ok(())
        },
    )
}

#[test]
fn a_wait_is_told_and_no_longer_once_it_asks_again() -> io::Result<()> {
    opencode("a_wait_is_told_and_no_longer_once_it_asks_again", |f| {
        start(f)?;
        let told = retries::wait_and_go_on(f)?;
        assert_eq!((told.tries, told.next_ms), (None, Some(4_102_444_800_000)));
        assert_eq!(told.said.as_deref(), Some("Too Many Requests"));
        Ok(())
    })
}

#[test]
fn an_output_that_opencode_put_in_a_file_is_kept_whole() -> io::Result<()> {
    opencode("an_output_that_opencode_put_in_a_file_is_kept_whole", |f| {
        start(f)?;
        f.send("log")?;
        let turn = f.settled()?;
        assert_eq!(turn.state, "completed", "{turn:?}");
        assert!(turn.steps[0].whole, "{turn:?}");
        let id = turn.steps[0].id.as_deref().unwrap();
        let all = f.chats()?.tool_output(turn.session, id)?.unwrap();
        assert_eq!(all.start.lines().count(), 9001);
        assert!(all.start.ends_with("THE END"));
        Ok(())
    })
}
