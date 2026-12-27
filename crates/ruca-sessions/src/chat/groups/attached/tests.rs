use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
    group: Uuid,
    bots: Vec<Uuid>,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let mut bots = ["A", "B"]
            .map(|name| {
                let folder = root.path().join(name);
                fs::create_dir(&folder)?;
                let role = bots::Role {
                    name: name.into(),
                    purpose: "Test room".into(),
                    watches: None,
                    does: None,
                    reports: None,
                };
                chats.register_bot(&folder, Provider::Codex, role)
            })
            .into_iter()
            .collect::<io::Result<Vec<_>>>()?;
        // Answers are listed by bot ID.
        bots.sort_by_key(Uuid::to_string);
        let group = chats.create_group("Team", &bots)?.id.parse().unwrap();
        Ok(Self {
            root,
            chats,
            group,
            bots,
        })
    }

    fn message(&self, text: &str) -> Message {
        Message {
            group: self.group,
            room: None,
            revision: 1,
            request: Uuid::new_v4(),
            text: text.into(),
            audience: Audience::All,
            reply_to: None,
        }
    }

    /// A folder cannot run, so no agent starts.
    fn post(&self, msg: Message, files: &[(String, Arc<[u8]>)]) -> io::Result<Post> {
        self.chats
            .post_group_with_files(msg, &[], files, self.root.path())
    }

    fn count(&self, table: &str) -> u64 {
        let sql = format!("SELECT count(*) FROM {table}");
        self.chats.db.query_row(&sql, [], |r| r.get(0)).unwrap()
    }

    #[track_caller]
    fn refuses(&self, msg: Message, files: &[(String, Arc<[u8]>)], why: &str) {
        let error = self.post(msg, files).err().expect(why).to_string();
        assert!(error.contains(why), "{error}");
        for table in [
            "chat_attachments",
            "chat_attachment_chunks",
            "chat_unsent_files",
            "bot_group_posts",
            "bot_group_deliveries",
        ] {
            assert_eq!(self.count(table), 0, "{table} after {why}");
        }
        let laid = self.root.path().join("profile/sessions/chat-files");
        let laid = fs::read_dir(laid).into_iter().flatten().count();
        assert_eq!(laid, 0, "copies after {why}");
    }
}

/// The store looks for the agent on PATH, which a test cannot set for its own process.
fn with_agent(name: &str, test: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    if std::env::var_os("RUCA_GROUP_FILES_TEST").is_some() {
        return test();
    }
    let bin = tempfile::tempdir()?;
    std::os::unix::fs::symlink("/usr/bin/false", bin.path().join("codex"))?;
    let child = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", &format!("chat::groups::attached::tests::{name}")])
        .env("HOME", bin.path())
        .env("PATH", bin.path())
        .env("RUCA_GROUP_FILES_TEST", "1")
        .output()?;
    let text = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && text.contains("1 passed"),
        "{text}{}",
        String::from_utf8_lossy(&child.stderr)
    );
    Ok(())
}

fn files() -> [(String, Arc<[u8]>); 2] {
    [
        ("a.pdf".into(), Arc::from(&b"%PDF\0\xff"[..])),
        ("b \"1\"`.zip".into(), Arc::from(&b"PK\x03\x04"[..])),
    ]
}

#[test]
fn every_bot_that_answers_has_a_copy_of_its_own() -> io::Result<()> {
    with_agent("every_bot_that_answers_has_a_copy_of_its_own", || {
        let f = Fixture::new()?;
        let (request, files) = (Uuid::new_v4(), files());
        let look = || Message {
            request,
            ..f.message("Look")
        };
        let post = f.post(look(), &files)?;
        assert_eq!((post.text.as_str(), post.words()), ("Look", "Look"));
        assert_eq!(post.replies.len(), 2);
        let mut paths = BTreeSet::new();
        for reply in &post.replies {
            let chat: Uuid = reply.chat.parse().unwrap();
            let turn = f.chats.history(chat, None, 1)?.remove(0);
            let (words, own) = files::split(&turn.prompt);
            assert_eq!((words, own.len()), ("Look", 2));
            assert_eq!(own[1].name, "b _1__.zip");
            for (file, (_, bytes)) in own.iter().zip(&files) {
                assert!(file.path.contains(&format!("/chat-files/{chat}/")));
                assert_eq!(fs::read(&file.path)?, **bytes);
                let mode = fs::metadata(&file.path)?.permissions().mode();
                assert_eq!(mode & 0o777, 0o600);
                paths.insert(file.path.clone());
            }
        }
        assert_eq!(paths.len(), 4);
        // What the clean-up finds of them a day later stays.
        let old = "UPDATE chat_attachments SET updated=1";
        f.chats.db.execute(old, []).map_err(db_err)?;
        f.chats.tidy_unsent_files()?;
        f.chats.tidy_files();
        assert!(paths.iter().all(|path| Path::new(path).exists()));

        // One request makes one post, and nothing more is stored for it.
        let again = f.post(look(), &files)?;
        assert_eq!((again.sequence, again.files.len()), (post.sequence, 2));
        assert_eq!(
            (f.count("bot_group_posts"), f.count("chat_attachments")),
            (1, 4)
        );

        // Without words, the names say everywhere what was posted.
        let only = f.post(f.message(" "), &files)?;
        assert_eq!(
            (only.text.as_str(), only.words()),
            ("a.pdf, b _1__.zip", "")
        );
        let turn = |post: &Post| {
            f.chats
                .history(post.replies[0].chat.parse().unwrap(), None, 1)
        };
        assert_eq!(files::split(&turn(&only)?[0].prompt).0, "");
        assert_eq!(
            f.chats.group_history(f.group, None, None, 5)?[1].files,
            only.files
        );
        let printed = serde_json::to_string(&only)?;
        assert!(printed.contains(&only.text) && !printed.contains("chat-files"));
        let answer = Message {
            reply_to: Some(only.sequence),
            ..f.message("And now?")
        };
        let answer = f.post(answer, &files[..1])?;
        let prompt = turn(&answer)?.remove(0).prompt;
        let (words, own) = files::split(&prompt);
        assert!(
            words.contains(&only.text) && words.ends_with("And now?"),
            "{words}"
        );
        assert_eq!(own.len(), 1);
        Ok(())
    })
}

#[test]
fn a_post_that_is_refused_leaves_nothing_of_its_files() -> io::Result<()> {
    with_agent("a_post_that_is_refused_leaves_nothing_of_its_files", || {
        let f = Fixture::new()?;
        let files = files();
        let note = Message {
            audience: Audience::OwnerNote,
            ..f.message("Look")
        };
        f.refuses(note, &files, "only to the bots that answer");
        let stale = Message {
            revision: 2,
            ..f.message("Look")
        };
        f.refuses(stale, &files, "revision changed");
        let many = vec![files[0].clone(); files::MAX + 1];
        f.refuses(f.message("Look"), &many, "up to 16 files");
        f.chats
            .db
            .execute_batch(
                "CREATE TEMP TRIGGER copied AFTER INSERT ON main.chat_unsent_files
                 BEGIN SELECT RAISE(ABORT,'copied'); END",
            )
            .map_err(db_err)?;
        let long = "a".repeat(TEXT_LIMIT + 1);
        f.refuses(f.message(&long), &files, "1–65536 bytes");
        let reply = Message {
            reply_to: Some(7),
            ..f.message("Look")
        };
        f.refuses(reply, &files, "Unknown post");
        f.chats
            .db
            .execute_batch("DROP TRIGGER copied")
            .map_err(db_err)?;
        // Two bots, and for each the stored file and its copy.
        let needed = 4 * files.iter().map(|(_, b)| b.len() as u64).sum::<u64>();
        attachments::DISK.set(Some(attachments::SPARE + needed - 1));
        f.refuses(f.message("Look"), &files, "each of the 2 bots that answer");
        attachments::DISK.set(None);
        // The first bot's file is stored when the disk refuses the next.
        f.chats
            .db
            .execute_batch(
                "CREATE TEMP TRIGGER full AFTER INSERT ON main.chat_unsent_files
                 WHEN (SELECT count(*) FROM chat_unsent_files)>2
                 BEGIN SELECT RAISE(ABORT,'database or disk is full'); END",
            )
            .map_err(db_err)?;
        f.refuses(f.message("Look"), &files, "disk is full");
        let place = f.root.path().join("profile/sessions/chat-files");
        fs::remove_dir(&place)?;
        fs::write(&place, "in the way")?;
        assert!(f.post(f.message("Look"), &files).is_err());
        assert_eq!(f.count("chat_attachments") + f.count("chats"), 0);
        fs::remove_file(&place)?;

        // The second bot starts to work elsewhere while the files are copied.
        f.chats
            .db
            .execute_batch(
                "DROP TRIGGER full;
                 CREATE TEMP TRIGGER busy AFTER INSERT ON main.chat_unsent_files
                 WHEN (SELECT count(*) FROM chat_unsent_files)=4
                 BEGIN INSERT INTO turns(chat,session,prompt,state,created)
                    SELECT chat,'00000000-0000-4000-8000-000000000001','x','running',4102444800000 FROM chat_attachments WHERE id=NEW.id; END",
            )
            .map_err(db_err)?;
        f.refuses(f.message("Look"), &files, BUSY);
        let left: Vec<_> = f.chats.list()?.iter().map(|chat| chat.id).collect();
        let (g, second) = (f.group.to_string(), f.chats.bot(f.bots[1])?);
        assert_eq!(left, [f.chats.group_chat(&g, &g, &second)?]);
        // It still does, so nothing is copied at all.
        f.refuses(f.message("Look"), &files, BUSY);
        Ok(())
    })
}

#[test]
fn a_refused_post_leaves_what_another_one_is_about_to_send() -> io::Result<()> {
    with_agent(
        "a_refused_post_leaves_what_another_one_is_about_to_send",
        || {
            let f = Fixture::new()?;
            let files = files();
            let other = f.message("Look");
            let (mut laid, mut stored) = (Laid::new(), vec![]);
            f.chats
                .lay_for_members(&other, &files, &mut laid, &mut stored)?;
            f.chats
                .db
                .execute_batch(
                    "CREATE TEMP TRIGGER full AFTER INSERT ON main.chat_unsent_files
                     BEGIN SELECT RAISE(ABORT,'database or disk is full'); END",
                )
                .map_err(db_err)?;
            assert!(f.post(f.message("And this"), &files).is_err());
            let post = f.chats.publish(&other, "Look", &[], &laid, f.root.path())?;
            assert_eq!(post.files, laid[&post.replies[0].bot].1);
            assert!(post.files.iter().all(|file| Path::new(&file.path).exists()));
            assert_eq!((post.replies.len(), f.count("chats")), (2, 2));
            Ok(())
        },
    )
}
