use super::*;
use crate::chat::{
    items::{Assignee, Change, LinkKind, Status},
    mailbox::Command,
    runs::Plan,
};

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
    bot: Uuid,
    other: Uuid,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
        let add = |name: &str| {
            let role = Role {
                name: name.into(),
                purpose: "Test".into(),
                watches: None,
                does: None,
                reports: None,
            };
            chats.register_bot(root.path(), Provider::Claude, role)
        };
        let (bot, other) = (add("Planner")?, add("Builder")?);
        Ok(Self {
            root,
            chats,
            bot,
            other,
        })
    }

    fn sql(&self, sql: &str, params: impl rusqlite::Params) {
        assert_eq!(self.chats.db.execute(sql, params).unwrap(), 1, "{sql}");
    }

    fn turn(&self, chat: Uuid, created: u64, state: &str) -> (u64, Uuid) {
        let session = Uuid::new_v4();
        self.sql(
            "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,'x','Built it',?,?)",
            params![chat.to_string(), session.to_string(), state, created],
        );
        (self.chats.db.last_insert_rowid() as u64, session)
    }

    fn change(&self, change: Change, at: u64) -> io::Result<u64> {
        let request = Uuid::new_v4();
        let made = self.chats.change_item(self.bot, request, None, change)?;
        self.sql(
            "UPDATE bot_item_events SET at=? WHERE request=?",
            params![at, request.to_string()],
        );
        Ok(made.number)
    }

    fn item(&self, chat: Option<Uuid>, title: &str, at: u64) -> io::Result<u64> {
        let change = Change::Add {
            chat,
            title: title.into(),
            description: "Private description".into(),
            done_means: String::new(),
            status: Status::Planned,
        };
        self.change(change, at)
    }
}

fn told(record: &Record) -> Vec<(Option<u64>, ItemChange, Option<&str>)> {
    record
        .entries
        .iter()
        .filter_map(|entry| match &entry.what {
            What::Item { change, text, .. } => Some((
                entry.turn,
                change.clone(),
                text.as_ref().map(|text| text.text.as_str()),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn item_changes_stand_after_the_turn_they_were_made_in_and_only_in_their_chat() -> io::Result<()> {
    let f = Fixture::new()?;
    let home = f.chats.open_bot_thread(f.bot, "home")?;
    let side = f.chats.open_bot_thread(f.bot, "side")?;
    let number = f.item(None, "Ship it", 50)?;
    f.item(Some(side), "Elsewhere", 60)?;
    assert_eq!(
        told(&f.chats.bot_record(home, None)?),
        [(None, ItemChange::Added, None)]
    );

    let turns: Vec<_> = [100, 200, 300]
        .map(|at| f.turn(home, at, "completed").0)
        .into();
    let set = |status, note: Option<&str>, reason: Option<&str>| Change::Set {
        number,
        title: None,
        description: None,
        done_means: None,
        status: Some(status),
        note: note.map(Into::into),
        reason: reason.map(Into::into),
    };
    f.change(set(Status::NeedsYou, Some("Which one?"), None), 150)?;
    let text = "é".repeat(TEXT + 1);
    f.change(Change::OwnerComment { number, text }, 200)?;
    let (kind, reference) = (LinkKind::Url, "https://example.com/a".into());
    let link = Change::Link {
        number,
        kind,
        reference,
    };
    f.change(link, 250)?;
    f.change(set(Status::Canceled, None, Some("Not needed")), 400)?;

    let all = f.chats.bot_record(home, Some(turns[0]..=turns[2]))?;
    let long = "é".repeat(TEXT);
    let expected = [
        (None, ItemChange::Added, None),
        (
            Some(turns[0]),
            ItemChange::Moved("needs_you".into()),
            Some("Which one?"),
        ),
        (
            Some(turns[1]),
            ItemChange::OwnerCommented,
            Some(long.as_str()),
        ),
        (
            Some(turns[1]),
            ItemChange::Linked,
            Some("https://example.com/a"),
        ),
        (
            Some(turns[2]),
            ItemChange::Moved("canceled".into()),
            Some("Not needed"),
        ),
    ];
    assert_eq!(told(&all), expected);
    assert!(matches!(
        &all.entries[2].what,
        What::Item { text: Some(text), .. } if text.cut
    ));
    // A page of older or newer turns has its own part of the record only.
    let middle = f.chats.bot_record(home, Some(turns[1]..=turns[1]))?;
    assert_eq!(told(&middle), expected[2..4]);

    // An item another bot took on is that bot's from there.
    let given = f.item(None, "Given away", 410)?;
    f.chats.reassign_owner_item(
        f.bot,
        given,
        1,
        Uuid::new_v4(),
        Assignee::Bot { bot_id: f.other },
        Some("Yours".into()),
    )?;
    assert_eq!(f.chats.bot_record(home, Some(turns[0]..=turns[2]))?, all);
    let theirs = f.chats.open_bot_thread(f.other, "home")?;
    assert_eq!(
        told(&f.chats.bot_record(theirs, None)?),
        [(None, ItemChange::Reassigned { owner: false }, Some("Yours"))]
    );
    Ok(())
}

#[test]
fn only_the_newest_entries_of_a_page_are_kept() -> io::Result<()> {
    let f = Fixture::new()?;
    let home = f.chats.open_bot_thread(f.bot, "home")?;
    let number = f.item(None, "Long", 1)?;
    for at in 0..ENTRIES as u64 {
        let text = format!("{at}");
        f.change(Change::Comment { number, text }, at + 2)?;
    }
    let record = f.chats.bot_record(home, None)?;
    assert!(record.more);
    assert_eq!(record.entries.len(), ENTRIES);
    assert_eq!(told(&record)[0].2, Some("0"));
    Ok(())
}

#[test]
fn a_handoff_shows_in_both_chats_and_a_gate_in_its_parent() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = &f.chats;
    let parent = chats.insert_task(&chats.bot(f.bot)?, "Plan")?;
    let child = chats.insert_task(&chats.bot(f.other)?, "build")?;
    let (asked, _) = f.turn(parent, 100, "completed");
    let (built, _) = f.turn(child, 150, "completed");
    chats.save_prompt(f.bot, "deploy", "Deploy it")?;
    chats.create_gate(
        f.bot,
        Uuid::new_v4(),
        Some(parent),
        "Deploy now?",
        &["deploy".into()],
        None,
    )?;
    f.sql(
        "INSERT INTO bot_handoffs(id,sender,target,grant_generation,parent,child,turn,saved)
         VALUES('request',?,?,'grant',?,?,?,'build')",
        params![
            f.bot.to_string(),
            f.other.to_string(),
            parent.to_string(),
            child.to_string(),
            built
        ],
    );
    let whole = |text: &str| Excerpt {
        text: text.into(),
        cut: false,
    };
    let sent = chats.bot_record(parent, Some(asked..=asked))?.entries;
    assert!(sent.iter().all(|entry| entry.turn == Some(asked)));
    let sent: Vec<_> = sent.into_iter().map(|entry| entry.what).collect();
    assert_eq!(
        sent,
        [
            What::HandedTo {
                bot: f.other,
                name: "Builder".into(),
                chat: child,
                saved: "build".into(),
                state: "completed".into(),
                reply: Some(whole("Built it")),
            },
            What::Gate {
                question: whole("Deploy now?"),
                status: "pending".into(),
                resolution: None,
            }
        ]
    );
    let taken = chats.bot_record(child, Some(built..=built))?.entries;
    assert!(taken[0].heads_turn());
    assert_eq!(
        taken,
        [Entry {
            turn: Some(built),
            at_ms: 150,
            what: What::HandedBy {
                bot: f.bot,
                name: "Planner".into(),
                chat: parent,
                saved: "build".into(),
            }
        }]
    );
    Ok(())
}

#[test]
fn run_mail_shows_in_the_chat_of_the_worker_that_asked() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = &f.chats;
    chats.save_prompt(f.other, "build", "x")?;
    let (run, task) = (Uuid::new_v4(), Uuid::new_v4());
    let runs = chats.runs(f.root.path())?;
    runs.create(run, "Release")?;
    runs.add_task(
        run,
        Plan {
            id: task,
            bot: f.other,
            saved: "build".into(),
            parent: None,
            requires: vec![],
        },
    )?;
    let chat = chats.insert_task(&chats.bot(f.other)?, "build")?;
    let (turn, _) = f.turn(chat, 100, "completed");
    f.sql(
        "INSERT INTO run_workers(task,chat,turn,created) VALUES(?,?,?,100)",
        params![task.to_string(), chat.to_string(), turn],
    );
    let shown = || chats.bot_record(chat, Some(turn..=turn));
    assert_eq!(shown()?, Record::default());
    let send = |command: Command| chats.run_mail(f.root.path(), run, &command);
    let asked = send(Command::Ask {
        from: format!("dispatch:{task}"),
        to: None,
        question: Some("Which environment?".into()),
        resume: None,
        request_id: Some(Uuid::new_v4()),
        options: Some("local, staging".into()),
        wait: false,
        timeout_ms: None,
    })?;
    send(Command::Reply {
        id: asked["messageId"].as_str().unwrap().parse().unwrap(),
        body: "staging".into(),
        from: None,
    })?;
    let said: Vec<_> = shown()?
        .entries
        .into_iter()
        .map(|entry| (entry.turn, entry.what))
        .collect();
    let whole = |text: &str| Excerpt {
        text: text.into(),
        cut: false,
    };
    assert_eq!(
        said,
        [
            (
                Some(turn),
                What::Asked {
                    text: whole("Which environment?"),
                    options: vec!["local".into(), "staging".into()],
                }
            ),
            (Some(turn), What::Answered(whole("staging")))
        ]
    );
    Ok(())
}

#[test]
fn a_group_post_names_its_room_in_the_member_s_chat() -> io::Result<()> {
    let f = Fixture::new()?;
    let group = f.chats.create_group("Team", &[f.bot, f.other])?;
    let g: Uuid = group.id.parse().unwrap();
    let room = f.chats.new_group_room(g, "Side")?;
    let member = f.chats.create(f.root.path(), Provider::Claude)?;
    let (turn, _) = f.turn(member, 100, "completed");
    f.sql(
        "INSERT INTO bot_group_chats SELECT ?1,g,bot,generation,?2 FROM bot_group_members WHERE g=?3 AND bot=?4",
        params![room.to_string(), member.to_string(), group.id, f.bot.to_string()],
    );
    f.sql(
        "INSERT INTO bot_group_posts(request,g,room,revision,audience,body,at) VALUES('r',?,?,1,'All','x',90)",
        params![group.id, room.to_string()],
    );
    f.sql(
        "INSERT INTO bot_group_deliveries VALUES(last_insert_rowid(),?,?,?)",
        params![f.bot.to_string(), member.to_string(), turn],
    );
    let entries = f.chats.bot_record(member, Some(turn..=turn))?.entries;
    assert_eq!(
        entries,
        [Entry {
            turn: Some(turn),
            at_ms: 90,
            what: What::Posted {
                group: g,
                name: "Team".into(),
                room,
                title: "Side".into(),
            }
        }]
    );
    assert!(entries[0].heads_turn());
    Ok(())
}

#[test]
fn an_automation_and_memory_changes_show_only_in_the_chat_they_were_made_in() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, bot) = (&f.chats, f.bot);
    let home = chats.open_bot_thread(bot, "home")?;
    let side = chats.open_bot_thread(bot, "side")?;
    chats.save_prompt(bot, "nightly", "Check it")?;
    let make = |chat: Option<Uuid>| {
        chats.create_schedule_with(&Default::default(), |chats| {
            let id = chats.schedule(bot, "nightly", 3600, false, false)?;
            if let Some(chat) = chat {
                chats.record_schedule_chat(id, chat)?;
            }
            Ok(id)
        })
    };
    make(None)?;
    let schedule = make(Some(home))?;
    chats.edit_memory(bot, None, Some("Made in Settings"), None)?;
    let edit = |old, new| chats.edit_memory_in(Some(home), bot, old, new, None);
    edit(None, Some("Use tabs"))?;
    let changed = edit(Some("Use tabs"), Some("Use spaces"))?;
    // A change that changes nothing has no row.
    edit(None, Some("Use spaces"))?;
    chats.undo_memory_in(Some(home), bot, changed.sequence)?;

    let whole = |text: &str| {
        Some(Excerpt {
            text: text.into(),
            cut: false,
        })
    };
    let shown = |exists| {
        vec![
            What::Automation {
                schedule,
                name: "nightly".into(),
                exists,
            },
            What::Memory {
                old: None,
                new: whole("Use tabs"),
            },
            What::Memory {
                old: whole("Use tabs"),
                new: whole("Use spaces"),
            },
            What::Memory {
                old: whole("Use spaces"),
                new: whole("Use tabs"),
            },
        ]
    };
    let read = |chat| -> io::Result<Vec<What>> {
        let entries = chats.bot_record(chat, None)?.entries;
        Ok(entries.into_iter().map(|entry| entry.what).collect())
    };
    // The automation came first, but all of it can fall in one millisecond.
    let mut found = read(home)?;
    found.sort_by_key(|what| !matches!(what, What::Automation { .. }));
    assert_eq!(found, shown(true));
    assert_eq!(read(side)?, []);
    chats.delete_schedule(schedule)?;
    assert!(read(home)?.contains(&shown(false)[0]));

    assert_eq!(chats.calling_chat(bot, Some(side))?, Some(side));
    assert!(chats.calling_chat(f.other, Some(side)).is_err());
    // Pruned history takes its link along.
    chats
        .db
        .execute("DELETE FROM bot_memory_history", [])
        .unwrap();
    let left: u64 = chats
        .db
        .query_row("SELECT count(*) FROM bot_memory_chats", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
    Ok(())
}
