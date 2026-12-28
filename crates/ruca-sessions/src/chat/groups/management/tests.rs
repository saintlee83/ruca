use super::*;

struct Fixture {
    _root: tempfile::TempDir,
    chats: Chats,
    bots: [Uuid; 2],
}

fn fixture() -> io::Result<Fixture> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let register = |name: &str| {
        let role = bots::Role {
            name: name.into(),
            purpose: "Test".into(),
            watches: None,
            does: None,
            reports: None,
        };
        chats.register_bot(root.path(), Provider::Codex, role)
    };
    let bots = [register("Ada")?, register("Bo")?];
    Ok(Fixture {
        _root: root,
        chats,
        bots,
    })
}

impl Fixture {
    fn group(&self, name: &str) -> io::Result<Uuid> {
        let group = self.chats.create_group(name, &self.bots)?;
        group.id.parse().map_err(io::Error::other)
    }

    /// A post in `room` and one bot's answer to it.
    fn post(&self, group: Uuid, room: Uuid, state: &str) -> io::Result<Uuid> {
        let post = self.chats.post_group(
            Message {
                group,
                room: Some(room),
                revision: self.chats.group(group)?.revision,
                request: Uuid::new_v4(),
                text: "Go".into(),
                audience: Audience::OwnerNote,
                reply_to: None,
            },
            Path::new(""),
        )?;
        let (g, r) = (group.to_string(), room.to_string());
        let chat = self
            .chats
            .group_chat(&g, &r, &self.chats.bot(self.bots[0])?)?;
        self.sql(
            "INSERT INTO turns(chat,session,prompt,state,answer,created) VALUES(?,?,'Go',?,'Done',?)",
            params![chat.to_string(), Uuid::new_v4().to_string(), state, now()],
        );
        self.sql(
            "INSERT INTO bot_group_deliveries VALUES(?,?,?,?)",
            params![
                post.sequence,
                self.bots[0].to_string(),
                chat.to_string(),
                self.chats.db.last_insert_rowid()
            ],
        );
        Ok(chat)
    }

    fn sql(&self, sql: &str, params: impl rusqlite::Params) {
        self.chats.db.execute(sql, params).unwrap();
    }

    fn rows(&self, table: &str) -> u64 {
        let sql = format!("SELECT count(*) FROM {table}");
        self.chats.db.query_row(&sql, [], |r| r.get(0)).unwrap()
    }
}

#[test]
fn a_group_goes_with_its_messages_and_leaves_its_bots_their_chats_and_other_groups()
-> io::Result<()> {
    let f = fixture()?;
    let chats = &f.chats;
    let (team, kept) = (f.group("Team")?, f.group("Kept")?);
    let side = chats.new_group_room(team, "Side")?;
    chats.rename_group_thread(team, side, 1, "Plans")?;
    let first = f.post(team, team, "completed")?;
    let second = f.post(team, side, "completed")?;
    f.post(kept, kept, "completed")?;
    chats.reorder_group(team, 1, 0)?;
    // Its other bot was opened there and never answered.
    let bo = chats.bot(f.bots[1])?;
    let silent = chats.group_chat(&team.to_string(), &team.to_string(), &bo)?;

    let shown = chats.review_group_deletion(team)?;
    assert_eq!((shown.threads, shown.messages, shown.chats), (2, 4, 2));
    assert_eq!(shown.silent, 1);
    f.post(team, team, "completed")?;
    let error = chats.delete_group(team, &shown).unwrap_err().to_string();
    assert!(error.contains("Nothing was deleted"), "{error}");
    let shown = chats.review_group_deletion(team)?;
    assert_eq!(shown.messages, 6);
    let mut gone = chats.delete_group(team, &shown)?;
    gone.threads.sort();
    let mut threads = vec![team, side];
    threads.sort();
    assert_eq!(gone.threads, threads);
    assert_eq!(gone.chats, [(silent, bo.cwd, None)]);

    assert!(chats.group(team).is_err());
    for (table, left) in [
        ("bot_groups", 1),
        ("bot_group_rooms", 1),
        ("bot_group_members", 2),
        ("bot_group_chats", 1),
        ("bot_group_posts", 1),
        ("bot_group_deliveries", 1),
        ("bot_group_order", 0),
        ("bot_thread_titles", 0),
        ("bots", 2),
    ] {
        assert_eq!(f.rows(table), left, "{table}");
    }
    for (chat, title) in [(first, "Team · Ada"), (second, "Plans · Ada")] {
        assert_eq!(chats.chat_title(chat)?.title.as_deref(), Some(title));
        assert!(chats.independent_chat(chat)?);
    }
    assert!(chats.new_group_room(team, "Late").is_err());
    Ok(())
}

#[test]
fn a_group_stays_while_a_bot_answers_in_it() -> io::Result<()> {
    let f = fixture()?;
    let team = f.group("Team")?;
    let shown = f.chats.review_group_deletion(team)?;
    f.post(team, team, "running")?;
    let error = f.chats.delete_group(team, &shown).unwrap_err().to_string();
    assert!(error.contains("still answering"), "{error}");
    assert!(f.chats.review_group_deletion(team).is_err());
    assert_eq!(f.rows("bot_group_posts"), 1);
    Ok(())
}
