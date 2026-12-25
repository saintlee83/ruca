use super::*;

struct Fixture {
    _temp: tempfile::TempDir,
    chats: Chats,
    bot: Uuid,
    number: u64,
}

fn role(name: &str) -> bots::Role {
    bots::Role {
        name: name.into(),
        purpose: "Plan".into(),
        watches: None,
        does: None,
        reports: None,
    }
}

fn fixture() -> io::Result<Fixture> {
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let bot = chats.register_bot(temp.path(), Provider::Claude, role("Planner"))?;
    let add = Change::Add {
        title: "Plan launch".into(),
        chat: None,
        description: String::new(),
        done_means: String::new(),
        status: Status::Working,
    };
    let number = chats.change_item(bot, Uuid::new_v4(), None, add)?.number;
    Ok(Fixture {
        _temp: temp,
        chats,
        bot,
        number,
    })
}

impl Fixture {
    fn link(&self, kind: LinkKind, reference: &str) -> io::Result<Receipt> {
        let link = Change::Link {
            number: self.number,
            kind,
            reference: reference.into(),
        };
        self.chats.change_item(self.bot, Uuid::new_v4(), None, link)
    }

    fn close(&self) -> io::Result<Receipt> {
        let close = Change::Set {
            number: self.number,
            title: None,
            description: None,
            done_means: None,
            status: Some(Status::Done),
            note: None,
            reason: None,
        };
        self.chats
            .change_item(self.bot, Uuid::new_v4(), None, close)
    }

    /// What an earlier Ruca writes: it knows no guard, only the tables.
    fn older_close(&self) -> rusqlite::Result<usize> {
        self.chats.db.execute(
            "UPDATE bot_items SET title=title,status=coalesce('done',status) WHERE number=?",
            [self.number],
        )
    }

    /// The close is refused for this reason, from here and from an earlier Ruca, and changes nothing.
    fn refused(&self, named: &str, older: &str) -> io::Result<()> {
        let before = self.chats.item(self.bot, self.number)?.revision;
        let error = self.close().err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
        assert!(error.to_string().contains(named), "{error}");
        let error = self.older_close().unwrap_err().to_string();
        assert!(error.contains(older), "{error}");
        let batch = self.chats.change_item_statuses(
            self.bot,
            Uuid::new_v4(),
            &[format!("{}:{before}", self.number)],
            Status::Done,
            None,
            None,
        );
        assert!(batch.unwrap_err().to_string().contains(named));
        let item = self.chats.item(self.bot, self.number)?;
        assert_eq!(
            (item.status.as_str(), item.revision),
            ("working", before),
            "{named}"
        );
        Ok(())
    }
}

#[test]
fn an_enabled_linked_automation_keeps_its_item_open() -> io::Result<()> {
    let f = fixture()?;
    f.chats.save_prompt(f.bot, "Nightly", "Check")?;
    let schedule = f.chats.schedule(f.bot, "Nightly", 3600, false, true)?;
    f.link(LinkKind::Schedule, &schedule.to_string())?;
    f.refused("Active wait: Nightly", "active wait")?;
    f.chats.set_schedule_enabled(schedule, false)?;
    f.close()?;
    Ok(())
}

#[test]
fn a_live_linked_worker_keeps_its_item_open_and_a_dead_one_does_not() -> io::Result<()> {
    let f = fixture()?;
    let chat = f
        .chats
        .insert_chat(&f.chats.bot(f.bot)?.cwd, Provider::Claude)?;
    f.chats
        .db
        .execute(
            "INSERT INTO bot_work(chat,bot,title,created) VALUES(?,?,'Fix the build',?)",
            params![chat.to_string(), f.bot.to_string(), now()],
        )
        .map_err(db_err)?;
    let turn = |created: u64| {
        f.chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'Go','running',?)",
                params![chat.to_string(), Uuid::new_v4().to_string(), created],
            )
            .map_err(db_err)
    };
    f.link(LinkKind::Task, &chat.to_string())?;
    turn(now())?;
    f.refused("Live worker: Fix the build", "live worker")?;
    f.chats
        .db
        .execute("UPDATE turns SET state='completed'", [])
        .map_err(db_err)?;
    // Its session is gone and it never reported an end.
    turn(1)?;
    f.close()?;
    Ok(())
}

#[test]
fn a_pull_request_last_seen_open_keeps_its_item_open_until_it_is_not() -> io::Result<()> {
    let f = fixture()?;
    let url = "https://github.com/Team/App/pull/12/files";
    f.link(LinkKind::Url, url)?;
    f.link(LinkKind::Url, "https://example.com/team/app/pull/12")?;
    f.chats.note_open_pulls("team/other", &[12], true, &[])?;
    f.chats.note_open_pulls("team/app", &[12, 40], true, &[])?;
    f.refused(&format!("Open pull request: {url}"), "open pull request")?;
    f.chats.note_open_pulls("team/other", &[], true, &[])?;
    f.refused(url, "open pull request")?;
    // Nothing read this project for a day, so what was seen no longer counts.
    let seen = f.chats.db.execute(
        "UPDATE bot_item_open_pulls SET seen=?",
        [now() - PULL_KNOWN_MS - 1000],
    );
    assert_eq!(seen.map_err(db_err)?, 1);
    f.chats.db.execute_batch("SAVEPOINT aged").map_err(db_err)?;
    assert_eq!(f.older_close().map_err(db_err)?, 1);
    f.chats
        .db
        .execute_batch("ROLLBACK TO aged; RELEASE aged")
        .map_err(db_err)?;
    f.chats.note_open_pulls("team/app", &[12], true, &[])?;
    f.refused(url, "open pull request")?;
    f.chats.note_open_pulls("team/app", &[40], true, &[])?;
    f.close()?;
    Ok(())
}

#[test]
fn a_pull_request_missing_from_a_partial_list_stays_open_until_it_is_read_as_closed()
-> io::Result<()> {
    let f = fixture()?;
    let url = "https://github.com/team/app/pull/12";
    f.link(LinkKind::Url, url)?;
    // Never seen: a partial list says nothing about it.
    f.chats.note_open_pulls("team/app", &[40], false, &[])?;
    let known = || {
        f.chats
            .db
            .query_row("SELECT count(*) FROM bot_item_open_pulls", [], |r| {
                r.get::<_, u64>(0)
            })
            .map_err(db_err)
    };
    assert_eq!(known()?, 0);
    f.chats.note_open_pulls("team/app", &[12], false, &[])?;
    f.chats.note_open_pulls("team/app", &[40], false, &[13])?;
    f.refused(url, "open pull request")?;
    f.chats.note_open_pulls("team/app", &[40], false, &[12])?;
    f.close()?;
    Ok(())
}

#[test]
fn a_repeated_link_is_refused_in_words() -> io::Result<()> {
    let f = fixture()?;
    f.link(LinkKind::Url, "https://example.com/plan")?;
    let revision = f.chats.item(f.bot, f.number)?.revision;
    let error = f
        .link(LinkKind::Url, "https://example.com/plan")
        .err()
        .unwrap();
    assert_eq!(error.to_string(), "This item already has that link");
    assert_eq!(f.chats.item(f.bot, f.number)?.revision, revision);
    Ok(())
}
