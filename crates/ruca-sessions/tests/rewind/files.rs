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

/// The chat's folder is also the agents' here.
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
            let db = Connection::open(chat.profile().join("sessions/chats.sqlite3")).unwrap();
            db.execute_batch(
                "CREATE TRIGGER fails BEFORE UPDATE OF chat ON turns BEGIN SELECT RAISE(ABORT,'no'); END;",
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

            // The snapshots of the turns that went stay for the undo, up to the next message.
            let count = || {
                let sql = "SELECT count(*) FROM chat_file_snapshots WHERE why IS NULL";
                db.query_row(sql, [], |r| r.get::<_, u64>(0)).unwrap()
            };
            assert_eq!(count(), 4);
            chat.send("five")?;
            // The worker tidies up after the turn has its end.
            let end = Instant::now() + Duration::from_secs(90);
            while count() != 2 {
                assert!(Instant::now() < end, "{} snapshots are left", count());
                thread::sleep(Duration::from_millis(20));
            }
            files(chat, &one)?;
            for gone in [three, four] {
                refused(chat, &gone, "No file snapshot was saved")?;
            }
            // Folders open again for agents and Ruca's own Git commands.
            assert!(!activity::closed(&chat.profile(), &chat.dir)?);
            assert!(!activity::mutation_in_flight(&chat.profile(), &chat.dir)?);
            Ok(())
        },
    )
}

#[test]
fn an_undo_brings_the_files_back_with_the_chat_or_neither() -> io::Result<()> {
    alone(
        "files::an_undo_brings_the_files_back_with_the_chat_or_neither",
        |chat| {
            repository(chat)?;
            let path = |name: &str| chat.dir.join(name);
            let read = |name: &str| fs::read_to_string(path(name)).ok();
            chat.send("edit a.new")?;
            let two = chat.send("edit b.new")?;
            chat.send("edit c.new")?;
            // By hand, once the agent was done. This file is told from the others. The clock of a
            // file system can be a few milliseconds behind the one that a turn's end is taken from.
            thread::sleep(Duration::from_millis(50));
            fs::write(path("c.new"), "by hand")?;
            let foreign = |files: &Files| -> Vec<_> {
                let files = files.plan.files.iter().map(|f| (f.path.clone(), f.foreign));
                files.collect()
            };
            let of = |path: &str, foreign| (path.to_owned(), foreign);
            let found = files(chat, &two)?;
            let first = [of("c.new", true), of("b.new", false), of("work.txt", false)];
            assert_eq!(foreign(&found), first);
            // The worker of the second one died, and a later one failed before it started: neither
            // has an end, and neither was at work when the file was written.
            let db = Connection::open(chat.profile().join("sessions/chats.sqlite3")).unwrap();
            let end = "SELECT finished FROM turns WHERE number=?";
            let end: u64 = db.query_row(end, [two.number], |r| r.get(0)).unwrap();
            let set = "UPDATE turns SET state=?,finished=? WHERE number=?";
            db.execute(set, params!["interrupted", None::<u64>, two.number])
                .unwrap();
            db.execute(
                "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,'x','failed','',?)",
                params![chat.id.to_string(), end],
            )
            .unwrap();
            assert_eq!(foreign(&files(chat, &two)?), first);
            db.execute("DELETE FROM turns WHERE session='x'", [])
                .unwrap();
            db.execute(set, params!["completed", end, two.number])
                .unwrap();
            let back = || -> io::Result<_> {
                let shown = (chat.review(&two)?, files(chat, &two)?);
                chat.chats()?.rewind_with_files(&shown.0, &shown.1)?;
                Ok(chat.chats()?.rewind_undo(chat.id)?.unwrap())
            };
            let undo = back()?;
            assert!(undo.has_files());
            assert_eq!((read("b.new"), read("c.new")), (None, None));

            // The user goes on in the files, and one that the rewind did not touch stays so.
            fs::write(path("work.txt"), "after")?;
            fs::write(path("mine.new"), "mine")?;
            let found = chat.chats()?.review_undo_files(&undo)?;
            let first = [of("work.txt", true), of("b.new", false), of("c.new", false)];
            assert_eq!(foreign(&found), first);

            // The files changed after the question.
            fs::write(path("work.txt"), "later")?;
            let undone = |found: &Files| chat.chats()?.undo_rewind(&undo, Some(found));
            let refused = undone(&found).unwrap_err();
            assert!(ruca_workspace::file_snapshots::Changed::is(&refused));
            assert_eq!(chat.said()?, ["edit a.new"]);

            // The chat can't be changed once the files are back.
            let fails = "CREATE TRIGGER fails BEFORE UPDATE OF chat ON turns
                BEGIN SELECT RAISE(ABORT,'no'); END;";
            db.execute_batch(fails).unwrap();
            let found = chat.chats()?.review_undo_files(&undo)?;
            assert!(undone(&found).is_err());
            assert_eq!(
                (read("work.txt"), read("b.new")),
                (Some("later".into()), None)
            );
            db.execute_batch("DROP TRIGGER fails").unwrap();

            // Ruca ended once they were back: the next try has nothing left to do for them.
            fs::write(path("work.txt"), "edit c.new")?;
            fs::write(path("b.new"), "new")?;
            let kept = undone(&chat.chats()?.review_undo_files(&undo)?)?;
            assert_eq!(kept, None);
            assert_eq!(chat.said()?.len(), 3);
            assert_eq!(read("work.txt").as_deref(), Some("edit c.new"));
            assert_eq!(read("c.new").as_deref(), Some("by hand"));
            assert_eq!(read("mine.new").as_deref(), Some("mine"));
            assert!(undone(&found).is_err());

            // The snapshot for it stays while it is offered, and goes with the next message.
            let user = git(chat, &["for-each-ref"]);
            let undo = back()?;
            let snapshot = "SELECT files FROM chat_rewind_undos";
            let snapshot: String = db.query_row(snapshot, [], |r| r.get(0)).unwrap();
            let kept = || {
                let stores = fs::read_dir(chat.profile().join("rewind-files")).unwrap();
                let mut stores = stores.flatten().map(|store| store.path().join("git"));
                stores.any(|store| {
                    let found = Command::new("git")
                        .args(["rev-parse", "--verify", "--quiet"])
                        .arg(format!("refs/ruca/{snapshot}"))
                        .env("GIT_DIR", store)
                        .output();
                    found.unwrap().status.success()
                })
            };
            let other = Chat {
                dir: chat.dir.clone(),
                id: chat.chats()?.create(&chat.dir, Provider::Claude)?,
            };
            other.send("one")?;
            fs::write(path("work.txt"), "after")?;
            let found = chat.chats()?.review_undo_files(&undo)?;
            let copies = chat.chats()?.undo_rewind(&undo, Some(&found))?.unwrap();
            assert_eq!(fs::read_to_string(copies.join("work.txt"))?, "after");
            assert_eq!(read("work.txt").as_deref(), Some("edit c.new"));
            assert!(kept());
            chat.send("two")?;
            let refused = chat.chats()?.review_undo_files(&undo).unwrap_err();
            assert!(refused.to_string().contains("can't be undone any more"));
            let end = Instant::now() + Duration::from_secs(90);
            while kept() {
                assert!(Instant::now() < end, "the snapshot stayed");
                thread::sleep(Duration::from_millis(50));
            }
            assert_eq!(git(chat, &["for-each-ref"]), user);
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
            let terminal = Store::at(&chat.profile())?.start(&chat.dir, &agent, worker)?;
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
            let db = Connection::open(chat.profile().join("sessions/chats.sqlite3")).unwrap();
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
            let db = Connection::open(chat.profile().join("sessions/chats.sqlite3")).unwrap();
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

#[test]
fn additional_files_require_individual_review_for_rewind_and_undo() -> io::Result<()> {
    alone(
        "files::additional_files_require_individual_review_for_rewind_and_undo",
        |chat| {
            repository(chat)?;
            let chats = chat.chats()?;
            let path = chat.dir.join("draft.txt");
            fs::write(&path, "before")?;
            let added = chats.review_extra_file(chat.id, &path)?;
            assert!(chats.extra_rewind_files(chat.id)?.is_empty());
            chats.add_extra_file(chat.id, &added)?;
            let turn = chat.send("one")?;
            fs::write(&path, "after")?;
            let shown = chat.review(&turn)?;
            let mut found = files(chat, &turn)?;
            assert!(!found.all_confirmed());
            let mut filtered = found.clone();
            filtered.plan.files.clear();
            assert!(!filtered.all_confirmed());
            assert!(chats.rewind_with_files(&shown, &found).is_err());
            assert_eq!(fs::read_to_string(&path)?, "after");
            found.confirm_file("draft.txt", true);
            assert!(found.all_confirmed());
            chats.rewind_with_files(&shown, &found)?;
            assert_eq!(fs::read_to_string(&path)?, "before");
            let undo = chats.rewind_undo(chat.id)?.unwrap();
            let mut pending = chats.review_undo_files(&undo)?;
            assert!(chats.undo_rewind(&undo, Some(&pending)).is_err());
            pending.confirm_file("draft.txt", true);
            chats.undo_rewind(&undo, Some(&pending))?;
            assert_eq!(fs::read_to_string(path)?, "after");
            chats.remove_extra_file(chat.id, "draft.txt")?;
            assert!(chats.extra_rewind_files(chat.id)?.is_empty());
            Ok(())
        },
    )
}
