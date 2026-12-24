//! Also rewind workspace files: what the turn's worker kept before the agent started.
use super::*;
use ruca_sessions::chat::rewind::Files;
use ruca_workspace::index::activity;

fn git(chat: &Chat, args: &[&str]) -> Vec<u8> {
    let who = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
    let mut git = Command::new("git");
    git.args(who).args(args).current_dir(&chat.dir);
    let out = git.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    out.stdout
}

/// The chat's folder is also the agents' and the profile's here.
fn repository(chat: &Chat) -> io::Result<()> {
    git(chat, &["init", "-q"]);
    fs::write(
        chat.dir.join(".git/info/exclude"),
        "/*\n!/work.txt\n!/*.new\n",
    )?;
    fs::write(chat.dir.join("work.txt"), "mine")?;
    git(chat, &["add", "work.txt"]);
    git(chat, &["commit", "-qm", "One"]);
    Ok(())
}

fn files(chat: &Chat, turn: &Turn) -> io::Result<Files> {
    chat.chats()?.review_rewind_files(chat.id, turn.number)
}

fn refused(chat: &Chat, turn: &Turn, why: &str) -> io::Result<()> {
    let said = files(chat, turn).unwrap_err().to_string();
    assert!(said.contains(why), "{said}");
    Ok(())
}

#[test]
fn the_files_go_back_with_the_chat_or_neither_does() -> io::Result<()> {
    alone(
        "files::the_files_go_back_with_the_chat_or_neither_does",
        |chat| {
            repository(chat)?;
            let read = || fs::read_to_string(chat.dir.join("work.txt"));
            let one = chat.send("edit a.new")?;
            let two = chat.send("edit b.new")?;
            let three = chat.send("edit c.new")?;
            assert_eq!(read()?, "edit c.new");
            let state = git(chat, &["status", "--porcelain", "-b"]);
            let index = fs::read(chat.dir.join(".git/index"))?;

            let shown = chat.review(&two)?;
            let found = files(chat, &two)?;
            assert_eq!((found.plan.put_back(), found.plan.deleted()), (1, 2));

            // The chat went on after the question: the files stay too.
            let four = chat.send("four")?;
            let error = chat.chats()?.rewind_with_files(&shown, &found);
            assert!(error.unwrap_err().to_string().contains("went on since"));
            assert_eq!(read()?, "edit c.new");
            let shown = chat.review(&two)?;

            // The chat can't be changed once the files are back.
            let db = Connection::open(chat.dir.join("profile/sessions/chats.sqlite3")).unwrap();
            db.execute_batch(
                "CREATE TRIGGER fails BEFORE DELETE ON turns BEGIN SELECT RAISE(ABORT,'no'); END;",
            )
            .unwrap();
            assert!(chat.chats()?.rewind_with_files(&shown, &found).is_err());
            assert_eq!(read()?, "edit c.new");
            assert!(chat.dir.join("c.new").exists());
            assert_eq!(chat.turns()?.len(), 4);
            db.execute_batch("DROP TRIGGER fails").unwrap();

            // The files changed after the question: the chat stays too.
            fs::write(chat.dir.join("work.txt"), "by hand")?;
            let error = chat.chats()?.rewind_with_files(&shown, &found);
            assert!(error.unwrap_err().to_string().contains("changed since"));
            assert_eq!(chat.turns()?.len(), 4);

            let found = files(chat, &two)?;
            let kept = chat.chats()?.rewind_with_files(&shown, &found)?.unwrap();
            assert_eq!(chat.said()?, ["edit a.new"]);
            assert_eq!(read()?, "edit a.new");
            assert!(chat.dir.join("a.new").exists());
            assert!(!chat.dir.join("b.new").exists());
            assert_eq!(fs::read_to_string(kept.join("work.txt"))?, "by hand");
            assert_eq!(fs::read(chat.dir.join(".git/index"))?, index);
            assert!(!state.is_empty());

            // Its snapshots go with a turn, and those of the others stay.
            let count = || {
                let sql = "SELECT count(*) FROM chat_file_snapshots WHERE why IS NULL";
                db.query_row(sql, [], |r| r.get::<_, u64>(0)).unwrap()
            };
            assert_eq!(count(), 1);
            chat.send("five")?;
            assert_eq!(count(), 2);
            files(chat, &one)?;
            for gone in [three, four] {
                refused(chat, &gone, "No file snapshot was saved")?;
            }
            // Folders open again for agents and Ruca's own Git commands.
            assert!(!activity::closed(&chat.dir.join("profile"), &chat.dir)?);
            assert!(!activity::mutation_in_flight(
                &chat.dir.join("profile"),
                &chat.dir
            )?);
            Ok(())
        },
    )
}

#[test]
fn without_a_snapshot_or_alone_in_the_workspace_only_the_chat_goes_back() -> io::Result<()> {
    alone(
        "files::without_a_snapshot_or_alone_in_the_workspace_only_the_chat_goes_back",
        |chat| {
            let one = chat.send("one")?;
            assert_eq!(one.state, "completed");
            refused(chat, &one, "not in a Git repository")?;
            repository(chat)?;
            let two = chat.send("edit a.new")?;
            files(chat, &two)?;

            // Another chat works in a folder of the same workspace.
            let inside = chat.dir.join("inside");
            fs::create_dir(&inside)?;
            let other = Chat {
                dir: inside.clone(),
                id: chat.chats()?.create(&inside, Provider::Claude)?,
            };
            let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
            let shown = (chat.review(&two)?, files(chat, &two)?);
            chat.chats()?.attended().send(other.id, "wait", worker)?;
            refused(chat, &two, "Another chat or agent")?;
            let error = chat.chats()?.rewind_with_files(&shown.0, &shown.1);
            let error = error.unwrap_err().to_string();
            assert!(error.contains("Another chat or agent"), "{error}");
            let running = |id| {
                let turn = chat.chats()?.history(id, None, 1)?.pop().unwrap();
                Ok::<_, io::Error>(["queued", "running"].contains(&&*turn.state))
            };
            let end = Instant::now() + Duration::from_secs(90);
            while chat.chats()?.cancel(other.id).is_err() || running(other.id)? {
                if !running(other.id)? {
                    break;
                }
                assert!(Instant::now() < end);
                thread::sleep(Duration::from_millis(50));
            }
            files(chat, &two)?;

            // An agent in a terminal that does not say what it does.
            let agent = [chat.dir.join("claude").into()];
            let terminal =
                Store::at(&chat.dir.join("profile"))?.start(&chat.dir, &agent, worker)?;
            refused(chat, &two, "Another chat or agent")?;
            terminal.stop()?;
            while files(chat, &two).is_err() {
                assert!(Instant::now() < end);
                thread::sleep(Duration::from_millis(50));
            }

            fs::write(chat.dir.join(".git/index.lock"), "")?;
            refused(chat, &two, "Git is busy")?;
            fs::remove_file(chat.dir.join(".git/index.lock"))?;

            // A turn of an earlier Ruca.
            let db = Connection::open(chat.dir.join("profile/sessions/chats.sqlite3")).unwrap();
            db.execute("DELETE FROM chat_file_snapshots", []).unwrap();
            refused(chat, &two, "No file snapshot was saved")?;
            chat.rewind(&two)?;
            assert_eq!(chat.said()?, ["one"]);
            assert!(chat.dir.join("a.new").exists());
            Ok(())
        },
    )
}

#[test]
fn after_two_late_snapshots_messages_go_without_one_for_a_while() -> io::Result<()> {
    alone(
        "files::after_two_late_snapshots_messages_go_without_one_for_a_while",
        |chat| {
            repository(chat)?;
            let turns = ["one", "two", "three"].map(|prompt| chat.send(prompt).unwrap());
            files(chat, &turns[2])?;
            let db = Connection::open(chat.dir.join("profile/sessions/chats.sqlite3")).unwrap();
            let run = |sql: &str| db.execute(sql, []).unwrap();
            run("UPDATE chat_file_snapshots SET why='The file snapshot for this message took too long, so the message went without one.'
                 WHERE session IN (SELECT session FROM turns WHERE prompt IN ('one','two'))");
            // One that worked came after them.
            files(chat, &chat.send("four")?)?;

            run("DELETE FROM turns WHERE prompt IN ('three','four')");
            refused(chat, &chat.send("five")?, "took too long here a moment ago")?;
            // Messages without one do not make the wait longer.
            run("UPDATE turns SET created=created-300000 WHERE prompt IN ('one','two')");
            files(chat, &chat.send("six")?)?;
            Ok(())
        },
    )
}
