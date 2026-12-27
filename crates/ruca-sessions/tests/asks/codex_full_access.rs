//! Codex in Full access runs over its app-server too, with the rights it has over `exec`.
use super::*;
use ruca_sessions::chat::codex::Selection;

/// The path, the kept lines and the counts of each edit.
fn edits(turn: &Turn) -> Vec<(&str, &str, usize, usize)> {
    let edits = turn.steps.iter().filter_map(|step| step.edit.as_ref());
    edits
        .map(|edit| (&*edit.path, &*edit.patch, edit.added, edit.removed))
        .collect()
}

#[test]
fn it_asks_nothing_with_or_without_somebody_there_and_shows_the_diffs() -> io::Result<()> {
    alone(
        "full_access::it_asks_nothing_with_or_without_somebody_there_and_shows_the_diffs",
        |f| {
            let chats = f.chats()?;
            chats.set_permission(f.id, Some("full-access"))?;
            let pick = Selection {
                model: Some("gpt-5.2-codex".into()),
                effort: Some("medium".into()),
                ..Selection::default()
            };
            chats.pick_codex(Some(f.id), &pick)?;
            let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
            let away = Store::at(&f.dir.join("profile"))?.chats()?;
            for (sent, chats) in [&chats, &away].into_iter().enumerate() {
                for mode in ["command", "more", "mcp", "refused"] {
                    chats.send(f.id, mode, worker)?;
                    let turn = f.settled()?;
                    assert_eq!((&*turn.state, &*turn.answer), ("completed", "done"));
                }
                let replies = f.lines("replies");
                assert_eq!(replies.len(), 12 * (sent + 1));
                for reply in &replies {
                    let (told, reply) = (reply, &reply["result"]);
                    let no = reply["decision"] == "decline"
                        || reply["action"] == "decline"
                        || reply["permissions"] == json!({})
                        || reply["answers"] == json!({})
                        || told["error"]["code"] == -32601;
                    assert!(no, "{told}");
                }
            }
            assert!(f.said()?.is_empty());
            away.send(f.id, "edit", worker)?;
            assert_eq!(
                edits(&f.settled()?),
                [
                    ("/work/a", "@@ -0,0 +1,1 @@\n+one\n", 1, 0),
                    ("/work/c", "@@ -1,2 +1,2 @@\n x\n-y\n+z\n", 1, 1),
                ]
            );
            let opened = f.lines("opened");
            assert_eq!(opened[0]["method"], "thread/start");
            assert_eq!(opened[1]["params"]["threadId"], THREAD);
            for params in opened.iter().map(|opened| &opened["params"]) {
                assert_eq!(params["approvalPolicy"], "never");
                assert_eq!(params["sandbox"], "danger-full-access");
                assert_eq!(params["model"], "gpt-5.2-codex");
                assert!(params["approvalsReviewer"].is_null());
            }
            let ran = f.lines("ran");
            assert!(
                ran.iter()
                    .all(|run| run[0] == "server" && run[1]["effort"] == "medium")
            );
            Ok(())
        },
    )
}

#[test]
fn a_message_goes_into_its_turn_also_when_nobody_sent_that_by_hand() -> io::Result<()> {
    alone(
        "full_access::a_message_goes_into_its_turn_also_when_nobody_sent_that_by_hand",
        |f| {
            f.chats()?.set_permission(f.id, Some("full-access"))?;
            let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
            let away = Store::at(&f.dir.join("profile"))?.chats()?;
            for chats in [&f.chats()?, &away] {
                chats.send(f.id, "steer-refused", worker)?;
                let refused = f.steer("back", &[])?;
                f.until(|chats| Ok(chats.queue_list(f.id)?.pop()))?;
                f.steer("read", &[])?;
                let turn = f.settled()?;
                assert_eq!(turn.answer, "done");
                let read = turn.steps.iter().find(|step| step.steer.is_some());
                assert_eq!(read.map(|step| &*step.target), Some("read"));
                let left = chats.queue_list(f.id)?;
                assert_eq!((left.len(), left[0].id), (1, refused.id));
                chats.queue_edit(f.id, left[0].id, left[0].revision, None)?;
            }
            // One that Codex took and did not read goes back too.
            away.send(f.id, "steer-unread", worker)?;
            f.steer("unread", &[])?;
            f.settled()?;
            assert_eq!(away.queue_list(f.id)?[0].prompt, "unread");
            Ok(())
        },
    )
}

#[test]
fn a_codex_that_cannot_do_the_same_runs_over_exec_without_a_word() -> io::Result<()> {
    alone(
        "full_access::a_codex_that_cannot_do_the_same_runs_over_exec_without_a_word",
        |f| {
            f.chats()?.set_permission(f.id, Some("full-access"))?;
            let over_exec = |about: &str| -> io::Result<()> {
                let before = f.lines("ran").len();
                f.send("command")?;
                let turn = f.settled()?;
                assert_eq!(
                    (&*turn.state, &*turn.answer, turn.error),
                    ("completed", "nobody to ask", None),
                    "{about}"
                );
                let ran = f.lines("ran").split_off(before);
                assert_eq!((ran.len(), &ran[0][0]), (1, &json!("exec")), "{about}");
                let args = ran[0][2].as_array().unwrap();
                assert!(args.contains(&json!("--dangerously-bypass-approvals-and-sandbox")));
                Ok(())
            };
            for (file, says) in [
                ("version", "0.179.9"),
                ("silent", ""),
                ("policy", "on-request"),
                ("login", "none"),
            ] {
                fs::write(f.dir.join(file), says)?;
                over_exec(file)?;
                fs::remove_file(f.dir.join(file))?;
            }
            let db = f.dir.join("profile/sessions/chats.sqlite3");
            let db = rusqlite::Connection::open(db).unwrap();
            let id = f.id.to_string();
            let sql = "INSERT INTO schedule_run_options(chat,schedule,extra_args) VALUES(?,'s','--model gpt-5')";
            db.execute(sql, [&id]).unwrap();
            over_exec("a run's own arguments")?;
            db.execute("DELETE FROM schedule_run_options", []).unwrap();
            assert!(f.said()?.is_empty());

            // The session that `exec` began goes on over the app-server.
            f.send("edit")?;
            let turn = f.settled()?;
            assert_eq!((&*turn.answer, edits(&turn).len()), ("done", 2));
            let opened = f.lines("opened").pop().unwrap();
            assert_eq!(opened["method"], "thread/resume");
            assert_eq!(opened["params"]["threadId"], THREAD);

            // SAFETY: this test is alone in its process, and nothing else runs in it now.
            unsafe { env::set_var("CODEX_API_KEY", "made-up") };
            over_exec("a key of its own")
        },
    )
}

#[test]
fn a_long_log_a_huge_file_and_an_early_end_do_not_hold_it_up() -> io::Result<()> {
    alone(
        "full_access::a_long_log_a_huge_file_and_an_early_end_do_not_hold_it_up",
        |f| {
            f.chats()?.set_permission(f.id, Some("full-access"))?;
            fs::write(f.dir.join("log"), "")?;
            f.send("huge")?;
            let turn = f.settled()?;
            assert_eq!((&*turn.state, turn.error.as_deref()), ("completed", None));
            assert_eq!(turn.answer, "done");
            assert_eq!(edits(&turn), [("/work/a", "@@ -0,0 +1,1 @@\n+one\n", 1, 0)]);
            let said = f.said()?;
            assert_eq!(said.len(), 1);
            assert!(said[0].contains("too long to show"), "{said:?}");
            f.send("early-end")?;
            let turn = f.settled()?;
            assert_eq!((&*turn.state, &*turn.answer), ("completed", "done"));
            let ran = f.lines("ran");
            assert!(ran.len() == 2 && ran.iter().all(|run| run[0] == "server"));
            Ok(())
        },
    )
}

#[test]
fn it_works_at_a_goal_for_as_many_turns_as_exec_does() -> io::Result<()> {
    alone(
        "full_access::it_works_at_a_goal_for_as_many_turns_as_exec_does",
        |f| {
            f.chats()?.set_permission(f.id, Some("full-access"))?;
            for (mode, answer) in [
                ("goal", "first\n\nsecond"),
                ("goal-old", "first"),
                ("goal-before", "first"),
            ] {
                f.send(mode)?;
                let turn = f.settled()?;
                assert_eq!(
                    (&*turn.state, &*turn.answer),
                    ("completed", answer),
                    "{mode}"
                );
                assert!(turn.steps.is_empty(), "{mode}: {:?}", turn.steps);
            }
            // Where Codex asks, a goal goes on with the next message.
            f.chats()?.set_permission(f.id, Some("ask"))?;
            f.send("goal")?;
            assert_eq!(f.settled()?.answer, "first");
            assert!(f.lines("late").is_empty());
            Ok(())
        },
    )
}

#[test]
fn a_stop_ends_it_and_a_crash_is_not_taken_for_an_end() -> io::Result<()> {
    alone(
        "full_access::a_stop_ends_it_and_a_crash_is_not_taken_for_an_end",
        |f| {
            f.chats()?.set_permission(f.id, Some("full-access"))?;
            f.send("steer-crash")?;
            f.steer("maybe", &[])?;
            assert_eq!(f.settled()?.state, "interrupted");
            f.send("goal-crash")?;
            let turn = f.settled()?;
            assert_eq!((&*turn.state, &*turn.answer), ("failed", "first"));
            f.send("limit")?;
            assert_eq!(f.settled()?.state, "failed");
            assert!(f.chats()?.usage_limit(f.id)?.is_some());
            f.send("steer-stop")?;
            let server = f.until(|_| Ok(f.lines("pid").pop()))?.to_string();
            f.chats()?.cancel(f.id)?;
            assert_eq!(f.settled()?.state, "interrupted");
            let there = || Command::new("kill").args(["-0", &server]).output();
            f.until(|_| Ok((!there()?.status.success()).then_some(())))
        },
    )
}
