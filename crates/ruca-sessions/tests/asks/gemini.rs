//! Gemini's turns over its protocol, and the messages that still go to it without.
use super::*;

const NEW: &str = "7feaabc0-8b5d-46bd-9709-038b5b409d63";

impl Chat {
    /// What is different about the stand-in from now on.
    fn how(&self, how: Value) -> io::Result<()> {
        fs::write(self.dir.join("how.json"), how.to_string())
    }

    fn turn(&self, prompt: &str) -> io::Result<Turn> {
        self.send(prompt)?;
        self.settled()
    }

    fn thread(&self) -> io::Result<Option<String>> {
        let db = rusqlite::Connection::open(self.dir.join("profile/sessions/chats.sqlite3"))
            .map_err(io::Error::other)?;
        db.query_row(
            "SELECT thread FROM chats WHERE id=?",
            [self.id.to_string()],
            |r| r.get(0),
        )
        .map_err(io::Error::other)
    }

    fn all_gone(&self) -> io::Result<()> {
        for pid in fs::read_to_string(self.dir.join("pids"))?.split(' ') {
            let end = Instant::now() + Duration::from_secs(60);
            loop {
                let state = Command::new("ps")
                    .args(["-o", "stat=", "-p", pid])
                    .output()?;
                let state = String::from_utf8_lossy(&state.stdout).trim().to_owned();
                if state.is_empty() || state.starts_with('Z') {
                    break;
                }
                assert!(Instant::now() < end, "{pid} is left");
                thread::sleep(Duration::from_millis(50));
            }
        }
        fs::remove_file(self.dir.join("pids"))
    }

    /// The ways the last messages took to the model, and with which rights.
    fn ways(&self) -> Vec<(String, String)> {
        let word = |line: &Value, key: &str| line[key].as_str().unwrap().to_owned();
        let lines = self.lines("reached");
        lines
            .iter()
            .map(|line| (word(line, "way"), word(line, "mode")))
            .collect()
    }
}

fn said(turn: &Turn) -> (&str, &str, &str) {
    let error = turn.error.as_deref().unwrap_or_default();
    (&turn.state, &turn.answer, error)
}

#[test]
fn only_a_quota_report_with_a_known_reset_can_be_continued() -> io::Result<()> {
    alone(
        "gemini::only_a_quota_report_with_a_known_reset_can_be_continued",
        Provider::Gemini,
        |f| {
            assert_eq!(f.turn("hello")?.state, "completed");
            assert_eq!(f.turn("error")?.state, "failed");
            assert!(f.chats()?.usage_limit(f.id)?.is_none());
            assert_eq!(f.turn("quota")?.state, "failed");
            let chats = f.chats()?;
            let limit = chats.usage_limit(f.id)?.unwrap();
            assert!(limit.resumable && limit.resets_ms.is_some() && !limit.scheduled);
            chats.schedule_after_limit(&limit, true)?;
            assert!(chats.usage_limit(f.id)?.unwrap().scheduled);
            chats.schedule_after_limit(&limit, false)?;
            assert_eq!(f.turn("again")?.state, "completed");
            assert!(chats.usage_limit(f.id)?.is_none());
            Ok(())
        },
    )
}

#[test]
fn a_plain_message_asks_and_goes_on_in_its_session() -> io::Result<()> {
    alone(
        "gemini::a_plain_message_asks_and_goes_on_in_its_session",
        Provider::Gemini,
        |f| {
            for (answer, option, made) in [
                (Answer::Deny(Some("Use mkdir".into())), "cancel", false),
                (Answer::Once, "proceed_once", true),
            ] {
                f.send("run")?;
                let ask = f.waiting(1)?.remove(0);
                let Wants::Tool(tool) = &ask.waiting.as_ref().unwrap() else {
                    panic!("{ask:?}");
                };
                assert_eq!(tool.name, "this command");
                assert_eq!(tool.description.as_deref(), Some("touch made"));
                assert!(f.answer(&ask, &answer)?);
                let turn = f.settled()?;
                assert_eq!(turn.state, "completed", "{turn:?}");
                assert_eq!(f.dir.join("made").exists(), made);
                assert_eq!(
                    f.lines("outcomes").last(),
                    Some(&json!({"outcome":"selected","optionId":option}))
                );
                let steps: Vec<_> = turn
                    .steps
                    .iter()
                    .map(|s| (&*s.action, &*s.target))
                    .collect();
                assert_eq!(steps, [("Ran", "touch made")]);
            }
            let next = f.chats()?.queue_list(f.id)?;
            assert_eq!((next.len(), &*next[0].prompt), (1, "Use mkdir"));
            // Nothing of the old messages, which it told again, is in the answer.
            let turn = f.turn("hello")?;
            assert_eq!(said(&turn), ("completed", "new answer", ""));
            let reached = f.lines("reached");
            assert_eq!(reached.len(), 3);
            assert!(reached.iter().all(|line| line["thread"] == NEW));
            let usage = f.chats()?.context_usage(f.id)?.unwrap();
            assert_eq!((usage.used, usage.window), (1050, 1_048_576));
            let bucket = f
                .chats()?
                .workspace_usage(&f.dir, 1, None, false)?
                .buckets
                .remove(0);
            assert_eq!(
                (
                    bucket.measured_turns,
                    bucket.input_tokens,
                    bucket.output_tokens
                ),
                (3, Some(6000), Some(300))
            );
            Ok(())
        },
    )
}

#[test]
fn the_rights_are_the_chosen_ones_or_the_message_goes_the_old_way() -> io::Result<()> {
    alone(
        "gemini::the_rights_are_the_chosen_ones_or_the_message_goes_the_old_way",
        Provider::Gemini,
        |f| {
            let chats = f.chats()?;
            for (permission, mode) in [
                ("ask", "default"),
                ("accept-edits", "autoEdit"),
                ("full-access", "yolo"),
            ] {
                chats.set_permission(f.id, Some(permission))?;
                assert_eq!(said(&f.turn("hello")?).1, "new answer");
                assert_eq!(f.ways().last().unwrap(), &("acp".into(), mode.into()));
            }
            // Nobody is asked with full access, nor in a turn the user did not send by hand.
            f.turn("run")?;
            chats.set_permission(f.id, Some("ask"))?;
            let unattended = Store::at(&f.dir.join("profile"))?.chats()?;
            unattended.send(f.id, "run", worker())?;
            assert_eq!(f.settled()?.state, "completed");
            assert_eq!(f.lines("outcomes"), vec![json!({"outcome":"cancelled"}); 2]);
            assert!(!f.dir.join("made").exists());
            assert!(f.said()?.is_empty());

            f.how(json!({"untrusted":true}))?;
            for (permission, mode) in [
                ("ask", "default"),
                ("accept-edits", "auto_edit"),
                ("full-access", "yolo"),
            ] {
                chats.set_permission(f.id, Some(permission))?;
                assert_eq!(said(&f.turn("hello")?).1, "old way");
                assert_eq!(f.ways().last().unwrap(), &("old".into(), mode.into()));
            }
            let notes = f.said()?;
            assert_eq!(notes.len(), 2, "{notes:?}");
            assert!(
                notes
                    .iter()
                    .all(|note| note.contains("does not trust this folder"))
            );
            Ok(())
        },
    )
}

#[test]
fn a_message_is_sent_once_whichever_way_it_goes() -> io::Result<()> {
    alone(
        "gemini::a_message_is_sent_once_whichever_way_it_goes",
        Provider::Gemini,
        |f| {
            assert_eq!(f.turn("hello")?.answer, "new answer");
            for (how, prompt, why) in [
                (json!({"version":"0.67.9"}), "hello", "0.68.0 or later"),
                (json!({"version":null}), "hello", "0.68.0 or later"),
                (json!({"signed_out":true}), "hello", "not signed in"),
                (json!({"dies":true}), "hello", "Cannot start: a reason"),
                (json!({}), "/deploy now", "as a command"),
            ] {
                f.how(how)?;
                let before = f.lines("reached").len();
                assert_eq!(said(&f.turn(prompt)?), ("completed", "old way", ""));
                let reached = f.lines("reached");
                assert_eq!(reached.len(), before + 1, "{why}");
                assert_eq!(reached[before]["text"], prompt);
                let notes = f.said()?;
                assert!(notes.last().unwrap().contains(why), "{notes:?}");
                if f.dir.join("pids").exists() {
                    f.all_gone()?;
                }
                // It goes on in the same session.
                let args = f.lines("started").pop().unwrap()["args"].to_string();
                assert!(args.contains(&format!(r#""--resume","{NEW}""#)), "{args}");
            }
            // A sandbox would read the whole input first, and no hook would see the tools. Gemini
            // is not even started for that.
            fs::create_dir_all(f.dir.join(".gemini"))?;
            let settings = f.dir.join(".gemini/settings.json");
            for (set, why) in [
                (r#""tools": { "sandbox": "docker" }"#, "sandbox"),
                (r#""hooks": { "BeforeTool": [] }"#, "hooks"),
            ] {
                fs::write(&settings, format!("{{ // mine\n {set} }}"))?;
                let before = f.lines("started").len();
                assert_eq!(f.turn("hello")?.answer, "old way");
                assert_eq!(f.lines("started").len(), before + 1);
                assert!(f.said()?.last().unwrap().contains(why));
            }
            fs::remove_file(settings)?;

            // And back, with what it told of the old messages left out.
            assert_eq!(f.turn("hello")?.answer, "new answer");
            assert_eq!(f.lines("reached").pop().unwrap()["thread"], NEW);
            // Once it was sent it goes no other way.
            let before = f.lines("reached").len();
            for (prompt, answer) in [("die", ""), ("die:late", "Some words")] {
                let turn = f.turn(prompt)?;
                assert_eq!((&*turn.state, &*turn.answer), ("failed", answer));
                assert!(turn.error.unwrap().contains("Crashed: a reason"));
            }
            assert_eq!(f.lines("reached").len(), before + 2);
            Ok(())
        },
    )
}

#[test]
fn a_session_in_which_nothing_was_answered_is_not_kept() -> io::Result<()> {
    alone(
        "gemini::a_session_in_which_nothing_was_answered_is_not_kept",
        Provider::Gemini,
        |f| {
            let turn = f.turn("error")?;
            assert_eq!(said(&turn), ("failed", "", "No quota left"));
            assert_eq!(f.thread()?, None);
            let turn = f.turn("nothing")?;
            assert_eq!(turn.state, "failed", "{turn:?}");
            assert!(turn.error.unwrap().contains("without an answer"));
            assert_eq!(f.thread()?, None);
            assert_eq!(f.turn("die:late")?.state, "failed");
            assert_eq!(f.thread()?.as_deref(), Some(NEW));
            Ok(())
        },
    )
}

#[test]
fn the_answer_holds_what_gemini_said_and_not_its_notices() -> io::Result<()> {
    alone(
        "gemini::the_answer_holds_what_gemini_said_and_not_its_notices",
        Provider::Gemini,
        |f| {
            let turn = f.turn("twice")?;
            assert_eq!(said(&turn), ("completed", "Before. the whole answer", ""));
            assert_eq!(turn.steps[0].server.as_deref(), Some("my-probe"));
            let turn = f.turn("mode:plan")?;
            assert_eq!(said(&turn), ("completed", "Before and after", ""));
            let turn = f.turn("mode:yolo")?;
            assert_eq!((&*turn.state, &*turn.answer), ("failed", "Before"));
            assert!(turn.error.unwrap().contains("more rights than you chose"));
            assert!(!f.dir.join("made").exists(), "it went on");
            for (reason, why) in [
                ("max_tokens", "longest answer"),
                ("max_turn_requests", "most steps"),
                ("later_word", "later_word"),
            ] {
                let turn = f.turn(&format!("stop:{reason}"))?;
                assert_eq!((&*turn.state, &*turn.answer), ("failed", "Cut"));
                assert!(turn.error.unwrap().contains(why));
            }
            fs::write(f.dir.join("a note.txt"), "x")?;
            f.turn("read @\"a note.txt\" now")?;
            assert_eq!(
                f.lines("reached").pop().unwrap()["blocks"],
                json!([{"type":"text","text":"read "},
                    {"type":"resource_link","uri":"file://a note.txt","name":"a note.txt"},
                    {"type":"text","text":" now"}])
            );
            Ok(())
        },
    )
}

#[test]
fn a_gemini_that_stays_after_its_turn_is_ended() -> io::Result<()> {
    alone(
        "gemini::a_gemini_that_stays_after_its_turn_is_ended",
        Provider::Gemini,
        |f| {
            f.how(json!({"stays":true}))?;
            assert_eq!(said(&f.turn("hello")?), ("completed", "new answer", ""));
            f.all_gone()
        },
    )
}
