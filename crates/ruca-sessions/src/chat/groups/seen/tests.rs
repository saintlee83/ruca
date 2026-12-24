use super::*;

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
    group: Uuid,
    bots: [Uuid; 2],
}

fn fixture() -> io::Result<Fixture> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let register = |name: &str| {
        chats.register_bot(
            root.path(),
            Provider::Codex,
            bots::Role {
                name: name.into(),
                purpose: "Test room".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )
    };
    let mut bots = [register("A")?, register("B")?];
    // Answers are listed by bot ID.
    bots.sort_by_key(Uuid::to_string);
    let group = chats.create_group("Team", &bots)?.id.parse().unwrap();
    Ok(Fixture {
        root,
        chats,
        group,
        bots,
    })
}

impl Fixture {
    fn message(&self, room: Uuid, text: &str, audience: Audience) -> Message {
        Message {
            group: self.group,
            room: Some(room),
            revision: 1,
            request: Uuid::new_v4(),
            text: text.into(),
            audience,
            reply_to: None,
        }
    }

    /// A post and one turn in `state` for each of `answers`, in the order of the bots.
    fn post(&self, room: Uuid, text: &str, answers: &[(&str, &str)]) -> io::Result<Vec<u64>> {
        let note = self.message(room, text, Audience::OwnerNote);
        let post = self.chats.post_group(note, Path::new(""))?.sequence;
        let (g, r) = (self.group.to_string(), room.to_string());
        let mut turns = vec![];
        for (bot, (state, answer)) in self.bots.iter().zip(answers) {
            let chat = self.chats.group_chat(&g, &r, &self.chats.bot(*bot)?)?;
            self.chats
                .db
                .execute(
                    "INSERT INTO turns(chat,session,prompt,state,answer,created) VALUES(?,?,'x',?,?,?)",
                    params![chat.to_string(), Uuid::new_v4().to_string(), state, answer, now() + 600_000],
                )
                .map_err(db_err)?;
            let turn = self.chats.db.last_insert_rowid();
            self.chats
                .db
                .execute(
                    "INSERT INTO bot_group_deliveries VALUES(?,?,?,?)",
                    params![post, bot.to_string(), chat.to_string(), turn],
                )
                .map_err(db_err)?;
            turns.push(turn as u64);
        }
        Ok(turns)
    }

    fn settle(&self, turn: u64, state: &str) -> io::Result<()> {
        self.chats
            .db
            .execute(
                "UPDATE turns SET state=? WHERE number=?",
                params![state, turn],
            )
            .map(|_| ())
            .map_err(db_err)
    }

    fn unseen(&self) -> io::Result<Vec<u64>> {
        let unseen = self.chats.unseen_group_answers(self.group)?;
        Ok(unseen.into_iter().map(|answer| answer.turn).collect())
    }

    #[cfg(unix)]
    fn count(&self, table: &str) -> i64 {
        self.chats
            .db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }
}

#[test]
fn an_answer_is_unread_until_it_was_on_show_in_whatever_order_members_finish() -> io::Result<()> {
    let f = fixture()?;
    let side = f.chats.new_group_room(f.group, "Side")?;
    f.post(f.group, "Only a note", &[])?;
    assert!(f.unseen()?.is_empty());
    let main = f.post(f.group, "Go", &[("running", ""), ("completed", "Done")])?;
    let other = f.post(side, "Go", &[("failed", "")])?;
    assert_eq!(
        f.chats.unseen_group_answers(f.group)?,
        [
            Unseen {
                room: f.group,
                turn: main[1],
                failed: false
            },
            Unseen {
                room: side,
                turn: other[0],
                failed: true
            }
        ]
    );
    // The first member still works: marking it now must not hide its answer later, and a room
    // marks only its own.
    f.chats
        .mark_group_answers_seen(f.group, &[main[0], main[1], other[0]])?;
    assert_eq!(f.unseen()?, other);
    f.settle(main[0], "completed")?;
    assert_eq!(f.unseen()?, [main[0], other[0]]);
    // Another client of the same profile sees the same marks.
    let elsewhere = Store::at(&f.root.path().join("profile"))?.chats()?;
    elsewhere.mark_group_answers_seen(f.group, &main)?;
    elsewhere.mark_group_answers_seen(side, &other)?;
    assert!(f.unseen()?.is_empty());
    let stopped = f.post(f.group, "Again", &[("running", "")])?;
    f.settle(stopped[0], "canceled")?;
    assert!(f.unseen()?.is_empty());
    Ok(())
}

#[test]
fn a_profile_without_marks_starts_with_its_old_answers_seen() -> io::Result<()> {
    let f = fixture()?;
    let turns = f.post(f.group, "Go", &[("completed", "Old"), ("running", "")])?;
    f.chats
        .db
        .execute_batch("DROP TABLE bot_group_answers_seen")
        .map_err(db_err)?;
    Store::at(&f.root.path().join("profile"))?.chats()?;
    assert!(f.unseen()?.is_empty());
    f.settle(turns[1], "completed")?;
    assert_eq!(f.unseen()?, [turns[1]]);
    Ok(())
}

#[test]
fn a_room_is_visited_whole_in_the_order_it_is_shown() -> io::Result<()> {
    let f = fixture()?;
    let side = f.chats.new_group_room(f.group, "Side")?;
    let long = "word ".repeat(2000);
    f.post(
        f.group,
        "First",
        &[("completed", &long), ("completed", "Two")],
    )?;
    f.post(side, "Elsewhere", &[])?;
    f.post(f.group, "Last", &[])?;
    let mut seen = vec![];
    f.chats
        .visit_group_messages(f.group, f.group, |post, text, answers| {
            seen.push((post, text.to_owned(), answers.to_vec()));
            true
        })?;
    assert_eq!(
        seen,
        [
            (1, "First".to_owned(), vec![long, "Two".to_owned()]),
            (3, "Last".to_owned(), vec![])
        ]
    );
    let shown = f.chats.group_history(f.group, None, None, 5)?;
    assert_eq!(shown[0].replies[1].answer, "Two");
    let other = f.chats.create_group("Other", &f.bots)?.id.parse().unwrap();
    assert!(
        f.chats
            .visit_group_messages(other, side, |_, _, _| true)
            .is_err()
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn pictures_reach_every_recipient_or_nothing_is_posted() -> io::Result<()> {
    // The store looks for the agent on PATH, which a test cannot set for its own process.
    if std::env::var_os("RUCA_GROUP_PICTURE_TEST").is_none() {
        let bin = tempfile::tempdir()?;
        std::os::unix::fs::symlink("/usr/bin/false", bin.path().join("codex"))?;
        let child = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "chat::groups::seen::tests::pictures_reach_every_recipient_or_nothing_is_posted",
            ])
            .env("PATH", bin.path())
            .env("RUCA_GROUP_PICTURE_TEST", "1")
            .status()?;
        assert!(child.success());
        return Ok(());
    }
    let f = fixture()?;
    let mut png = io::Cursor::new(Vec::new());
    image::RgbImage::new(9, 9)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png: Arc<[u8]> = png.into_inner().into();
    let picture = [("shot.png".to_owned(), png.clone())];
    // A folder cannot run, so no agent starts.
    let worker = f.root.path();
    let all = |f: &Fixture| f.message(f.group, "Look", Audience::All);

    let note = f.message(f.group, "Look", Audience::OwnerNote);
    let refused = f.chats.post_group_with_images(note, &picture, worker);
    assert!(refused.is_err_and(|e| e.to_string().contains("only to the bots that answer")));
    let broken = [("shot.png".to_owned(), Arc::from(&b"text"[..]))];
    assert!(
        f.chats
            .post_group_with_images(all(&f), &broken, worker)
            .is_err()
    );
    // The second recipient is busy after the first already has its copy.
    let g = f.group.to_string();
    let busy = f.chats.group_chat(&g, &g, &f.chats.bot(f.bots[1])?)?;
    f.chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'x','running',?)",
            params![
                busy.to_string(),
                Uuid::new_v4().to_string(),
                now() + 600_000
            ],
        )
        .map_err(db_err)?;
    assert!(
        f.chats
            .post_group_with_images(all(&f), &picture, worker)
            .is_err()
    );
    for table in [
        "chat_attachments",
        "chat_attachment_chunks",
        "bot_group_posts",
    ] {
        assert_eq!(f.count(table), 0, "{table}");
    }

    f.settle(1, "completed")?;
    // Starting the first member takes longer than a turn may stay without a worker.
    f.chats
        .db
        .execute_batch(
            "CREATE TEMP TRIGGER slow_start AFTER UPDATE OF state ON main.turns
             BEGIN UPDATE turns SET created=1 WHERE state='queued'; END;",
        )
        .map_err(db_err)?;
    let post = f.chats.post_group_with_images(all(&f), &picture, worker)?;
    let expired: u64 = f
        .chats
        .db
        .query_row("SELECT count(*) FROM turns WHERE created=1", [], |r| {
            r.get(0)
        })
        .map_err(db_err)?;
    assert_eq!(
        expired, 0,
        "a waiting member could be ended before its start"
    );
    assert_eq!(post.replies.len(), 2);
    for reply in &post.replies {
        let chat = reply.chat.parse().unwrap();
        let turn = f.chats.history(chat, None, 1)?.pop().unwrap();
        assert_eq!((turn.number, turn.state.as_str()), (reply.turn, "failed"));
        let [id] = turn.image_attachments[..] else {
            panic!("{:?}", turn.image_attachments);
        };
        let (item, bytes) = f.chats.verified_attachment(chat, id, 1 << 20)?;
        assert_eq!((item.name.as_str(), bytes), ("shot.png", png.to_vec()));
    }
    let (chat, ids) = post.images.unwrap();
    assert_eq!(
        (chat.to_string(), ids.len()),
        (post.replies[0].chat.clone(), 1)
    );
    assert!(
        !serde_json::to_string(&f.chats.group_history(f.group, None, None, 5)?)?.contains("images")
    );
    Ok(())
}
