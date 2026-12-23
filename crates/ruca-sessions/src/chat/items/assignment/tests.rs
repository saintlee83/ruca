use super::*;
use std::sync::Barrier;

fn fixture() -> io::Result<(tempfile::TempDir, Chats, Uuid, Receipt)> {
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let bot = chats.register_bot(
        temp.path(),
        Provider::Claude,
        bots::Role {
            name: "Planner".into(),
            purpose: "Plan".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    let item = chats.change_item(
        bot,
        Uuid::new_v4(),
        None,
        Change::Add {
            title: "Plan launch".into(),
            chat: None,
            description: "Scope".into(),
            done_means: "Ship".into(),
            status: Status::Planned,
        },
    )?;
    Ok((temp, chats, bot, item))
}

fn set(number: u64, status: Status) -> Change {
    Change::Set {
        number,
        title: None,
        description: None,
        done_means: None,
        status: Some(status),
        note: None,
        reason: None,
    }
}

#[test]
fn responsibility_moves_without_changing_chat_links_status_or_prior_history() -> io::Result<()> {
    let (temp, chats, bot, item) = fixture()?;
    let number = item.number;
    chats.save_prompt(bot, "local", "offline only")?;
    let schedule = chats.schedule(bot, "local", 3600, false, false)?;
    chats.change_item(
        bot,
        Uuid::new_v4(),
        Some(1),
        Change::Link {
            number,
            kind: LinkKind::Schedule,
            reference: schedule.to_string(),
        },
    )?;
    chats.change_item(bot, Uuid::new_v4(), Some(2), set(number, Status::NeedsYou))?;
    let before = chats.owner_item(bot, number, None, 20)?;
    chats.mark_owner_items(bot, json!({"1":{"seen":3}}), &[], None)?;
    let suggestion = chats.suggest_board_items(bot)?.remove(0);
    let request = Uuid::new_v4();
    let take = |chats: &Chats| {
        chats.reassign_owner_item(
            bot,
            number,
            3,
            request,
            Assignee::Owner {},
            Some("I will do this".into()),
        )
    };
    let receipt = take(&chats)?;
    assert_eq!(receipt["unchanged"], false);
    assert_eq!(receipt["eventId"], "e4");
    assert_eq!(receipt["item"]["revision"], 4);
    assert_eq!(receipt["item"]["assignee"], json!({"kind":"owner"}));
    assert!(chats.bot_suggestions(bot)?.is_empty());
    assert!(chats.suggest_board_items(bot)?.is_empty());
    assert!(
        chats
            .resolve_suggestion(bot, suggestion.suggestion_id, true)
            .is_err()
    );
    let owner = chats.owner_item(bot, number, None, 20)?;
    assert_eq!(owner["item"]["chat"], before["item"]["chat"]);
    assert_eq!(owner["item"]["bot"], before["item"]["bot"]);
    assert_eq!(owner["links"], before["links"]);
    assert_eq!(
        &owner["events"].as_array().unwrap()[1..],
        before["events"].as_array().unwrap()
    );
    let event = &owner["events"][0]["operation"]["change"];
    assert_eq!(event["kind"], "owner_reassign");
    assert_eq!(event["from"], json!({"kind":"bot","botId":bot}));
    assert_eq!(event["note"], "I will do this");
    assert_eq!(owner["item"]["status"], "needs_you");
    let board = chats.owner_board(bot, &[], false, None, 10)?;
    assert_eq!(board["items"][0]["assignee"]["kind"], "owner");
    assert_eq!(board["items"][0]["othersLastEventId"], "e3");
    assert_eq!(board["counts"]["unreadNeedsYou"], 0);
    drop(chats);
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    assert_eq!(take(&chats)?, receipt);
    assert_eq!(
        chats.items(bot, None, None, false, None, 10)?.items[0].assignee,
        Assignee::Owner {}
    );
    chats.change_item(
        bot,
        Uuid::new_v4(),
        Some(4),
        Change::Snooze {
            number,
            until: Some(now() + 60_000),
        },
    )?;
    let back = chats.reassign_owner_item(
        bot,
        number,
        5,
        Uuid::new_v4(),
        Assignee::Bot { bot_id: bot },
        None,
    )?;
    assert_eq!(back["item"]["revision"], 6);
    let returned = chats.item_detail(bot, number, 0, 20)?;
    assert_eq!(returned.item.assignee, Assignee::Bot { bot_id: bot });
    assert_eq!(returned.item.snoozed_until_ms, None);
    assert_eq!(returned.item.status, "needs_you");
    assert_eq!(returned.events.len(), 6);
    assert!(chats.bot_suggestions(bot)?.is_empty());
    let new = chats.suggest_board_items(bot)?.remove(0);
    assert_ne!(new.suggestion_id, suggestion.suggestion_id);
    assert_eq!(new.revision, 6);
    assert!(
        chats
            .resolve_suggestion(bot, suggestion.suggestion_id, true)
            .is_err()
    );
    assert_eq!(take(&chats)?, receipt);
    assert_eq!(
        chats.bot_suggestions(bot)?[0].suggestion_id,
        new.suggestion_id
    );
    assert_eq!(chats.item_detail(bot, number, 0, 20)?.item.revision, 6);
    assert!(chats.work(bot, 10)?.is_empty());
    assert!(!chats.schedule_by_id(schedule)?.enabled);
    Ok(())
}

#[test]
fn unchanged_requests_reserve_their_key_and_incompatible_or_closed_actions_are_refused()
-> io::Result<()> {
    let (_temp, chats, bot, item) = fixture()?;
    let number = item.number;
    let key = Uuid::new_v4();
    let current = Assignee::Bot { bot_id: bot };
    let noop = chats.reassign_owner_item(bot, number, 1, key, current, None)?;
    assert_eq!(noop["unchanged"], true);
    assert!(noop["eventId"].is_null());
    assert_eq!(
        noop,
        chats.reassign_owner_item(bot, number, 1, key, current, None)?
    );
    assert!(
        chats
            .reassign_owner_item(bot, number, 1, key, Assignee::Owner {}, None)
            .is_err()
    );
    assert!(
        chats
            .change_item(
                bot,
                key,
                Some(1),
                Change::OwnerComment {
                    number,
                    text: "conflict".into()
                }
            )
            .is_err()
    );
    assert!(
        chats
            .reassign_owner_item(bot, number, 1, item.request_id, current, None)
            .is_err()
    );
    assert!(
        chats
            .reassign_owner_item(
                bot,
                number,
                1,
                Uuid::new_v4(),
                Assignee::Bot {
                    bot_id: Uuid::new_v4()
                },
                None
            )
            .is_err()
    );
    assert!(
        chats
            .reassign_owner_item(bot, number, 2, Uuid::new_v4(), Assignee::Owner {}, None)
            .is_err()
    );
    assert_eq!(
        chats.owner_board(bot, &[], false, None, 10)?["boardRevision"],
        1
    );
    chats.change_item(bot, Uuid::new_v4(), Some(1), set(number, Status::Done))?;
    assert!(
        chats
            .reassign_owner_item(bot, number, 2, Uuid::new_v4(), Assignee::Owner {}, None)
            .is_err()
    );
    assert_eq!(chats.item_detail(bot, number, 0, 10)?.events.len(), 2);
    Ok(())
}

#[test]
fn competing_owner_changes_at_one_revision_have_a_single_winner() -> io::Result<()> {
    let (temp, chats, bot, item) = fixture()?;
    let profile = temp.path().join("profile");
    let a = Store::at(&profile)?.chats()?;
    let b = Store::at(&profile)?.chats()?;
    let gate = Barrier::new(2);
    let take = |client: Chats| {
        gate.wait();
        client.reassign_owner_item(
            bot,
            item.number,
            1,
            Uuid::new_v4(),
            Assignee::Owner {},
            None,
        )
    };
    let outcomes = std::thread::scope(|scope| {
        let a = scope.spawn(|| take(a));
        let b = scope.spawn(|| take(b));
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(outcomes.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(chats.item_detail(bot, item.number, 0, 10)?.events.len(), 2);
    assert!(chats.suggest_board_items(bot)?.is_empty());
    Ok(())
}

#[test]
fn a_failed_event_write_rolls_back_the_owner_and_suggestion_together() -> io::Result<()> {
    let (_temp, chats, bot, item) = fixture()?;
    let selected = chats.suggest_board_items(bot)?.remove(0);
    chats
        .db
        .execute_batch(
            "CREATE TEMP TRIGGER deny_reassign BEFORE INSERT ON bot_item_events
         BEGIN SELECT RAISE(ABORT,'fixture failure'); END;",
        )
        .map_err(db_err)?;
    assert!(
        chats
            .reassign_owner_item(
                bot,
                item.number,
                1,
                Uuid::new_v4(),
                Assignee::Owner {},
                None
            )
            .is_err()
    );
    let current = chats.item_detail(bot, item.number, 0, 10)?;
    assert_eq!(current.item.assignee, Assignee::Bot { bot_id: bot });
    assert_eq!(current.item.revision, 1);
    assert_eq!(
        chats.bot_suggestions(bot)?[0].suggestion_id,
        selected.suggestion_id
    );
    Ok(())
}

#[test]
fn owner_assignment_blocks_even_an_old_client_suggestion_at_the_matching_revision() -> io::Result<()>
{
    let (_temp, chats, bot, item) = fixture()?;
    let first = chats.suggest_board_items(bot)?.remove(0);
    chats.resolve_suggestion(bot, first.suggestion_id, false)?;
    chats.reassign_owner_item(
        bot,
        item.number,
        1,
        Uuid::new_v4(),
        Assignee::Owner {},
        None,
    )?;
    chats
        .db
        .execute(
            "INSERT INTO bot_next(bot,item,revision,created) VALUES(?,?,2,?)",
            params![bot.to_string(), item.number, now()],
        )
        .map_err(db_err)?;
    let stale = chats.db.last_insert_rowid() as u64;
    assert!(chats.bot_suggestions(bot)?.is_empty());
    assert!(chats.resolve_suggestion(bot, stale, true).is_err());
    assert!(chats.mark_suggestions_seen(bot, stale).is_err());
    chats.reassign_owner_item(
        bot,
        item.number,
        2,
        Uuid::new_v4(),
        Assignee::Bot { bot_id: bot },
        None,
    )?;
    let new = chats.suggest_board_items(bot)?.remove(0);
    assert_ne!(new.suggestion_id, stale);
    assert!(
        chats
            .resolve_suggestion(bot, first.suggestion_id, true)
            .is_err()
    );
    let status: String = chats
        .db
        .query_row(
            "SELECT outcome FROM bot_next WHERE id=?",
            [first.suggestion_id],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    assert_eq!(status, "dismissed");
    Ok(())
}

#[test]
fn another_bot_takes_the_item_with_its_history_and_can_hand_it_back() -> io::Result<()> {
    let (temp, chats, bot, item) = fixture()?;
    let number = item.number;
    let folder = temp.path().join("other");
    std::fs::create_dir(&folder)?;
    std::fs::write(temp.path().join("notes.md"), "notes")?;
    let role = chats.bot(bot)?.role;
    let other = chats.register_bot(&folder, Provider::Claude, role)?;
    for change in [
        Change::Link {
            number,
            kind: LinkKind::File,
            reference: "notes.md".into(),
        },
        set(number, Status::NeedsYou),
        Change::Snooze {
            number,
            until: Some(now() + 60_000),
        },
    ] {
        let revision = chats.item(bot, number)?.revision;
        chats.change_item(bot, Uuid::new_v4(), Some(revision), change)?;
    }
    // The other board was opened before, and has its own events.
    chats.change_item(
        other,
        Uuid::new_v4(),
        None,
        Change::Add {
            title: "Own work".into(),
            chat: None,
            description: String::new(),
            done_means: String::new(),
            status: Status::Planned,
        },
    )?;
    chats.board_opened(other, 1)?;
    chats.mark_owner_items(other, json!({}), &[], None)?;
    let request = Uuid::new_v4();
    let hand = || {
        chats.reassign_owner_item(
            bot,
            number,
            4,
            request,
            Assignee::Bot { bot_id: other },
            Some("Yours".into()),
        )
    };
    let receipt = hand()?;
    assert_eq!(receipt["item"]["bot"], json!(other));
    assert_eq!(receipt["eventId"], "e2");
    assert_eq!(hand()?, receipt);
    assert_eq!(
        chats.item(bot, number).err().map(|e| e.kind()),
        Some(io::ErrorKind::NotFound)
    );
    let moved = chats.item_detail(other, number, 0, 20)?;
    assert_eq!(moved.item.assignee, Assignee::Bot { bot_id: other });
    assert_eq!(moved.item.status, "needs_you");
    assert_eq!(moved.item.snoozed_until_ms, None);
    assert_eq!(
        moved.item.chat,
        chats.open_bot_thread(other, "home")?.to_string()
    );
    assert_eq!(moved.events.len(), 5);
    assert_eq!(moved.events[4].operation["change"]["note"], "Yours");
    let notes = chats.bot(bot)?.cwd.join("notes.md");
    assert_eq!(moved.links[0].reference, notes.to_str().unwrap());
    // Five revisions arrived with one event, so later news still counts as unread.
    let board = chats.owner_board(other, &[], false, None, 10)?;
    assert_eq!(board["boardRevision"], 2);
    assert_eq!(board["counts"]["needsYou"], 1);
    chats.change_item(
        other,
        Uuid::new_v4(),
        Some(5),
        Change::Comment {
            number,
            text: "Question".into(),
        },
    )?;
    let board = chats.owner_board(other, &[], false, None, 10)?;
    assert_eq!(board["counts"]["unreadNeedsYou"], 1);
    assert_eq!(
        chats.owner_board(bot, &[], false, None, 10)?["boardRevision"],
        4
    );

    let back = Assignee::Bot { bot_id: bot };
    chats.reassign_owner_item(other, number, 6, Uuid::new_v4(), back, None)?;
    assert_eq!(chats.item_detail(bot, number, 0, 20)?.events.len(), 7);
    assert!(chats.work(other, 10)?.is_empty());
    Ok(())
}

#[test]
fn an_item_from_another_bot_can_be_marked_before_that_bot_writes_to_it() -> io::Result<()> {
    // The receiving board has its activity index already, or gets it with the first mark.
    for indexed in [false, true] {
        let (temp, chats, bot, item) = fixture()?;
        let number = item.number;
        let other = chats.register_bot(temp.path(), Provider::Claude, chats.bot(bot)?.role)?;
        chats.change_item(bot, Uuid::new_v4(), None, set(number, Status::NeedsYou))?;
        // The first bot's owner has cleared it, then took it over.
        chats.mark_owner_items(bot, json!({"1":{"cleared":2}}), &[], None)?;
        if indexed {
            chats.mark_owner_items(other, json!({}), &[], None)?;
        }
        let give = |from, revision, to| {
            chats.reassign_owner_item(from, number, revision, Uuid::new_v4(), to, None)
        };
        give(bot, 2, Assignee::Owner {})?;
        give(bot, 3, Assignee::Bot { bot_id: other })?;
        let board = |bot| chats.owner_board(bot, &[], false, None, 10);
        let listed = |bot| {
            chats
                .items(bot, None, Some(Status::NeedsYou), false, None, 10)
                .map(|page| page.items.len())
        };
        let arrived = board(other)?;
        assert_eq!(arrived["items"][0]["othersLastEventId"], "e1");
        assert_eq!(arrived["counts"]["needsYou"], 1);
        let clear = |bot, event: u64| {
            chats.mark_owner_items(bot, json!({"1":{"seen":event,"cleared":event}}), &[], None)
        };
        clear(other, 1)?;
        assert_eq!(board(other)?["counts"]["needsYou"], 0);
        assert_eq!(listed(other)?, 0);

        // The owner's own events do not bring it back. The bot's next one does.
        give(other, 4, Assignee::Owner {})?;
        give(other, 5, Assignee::Bot { bot_id: other })?;
        assert_eq!(board(other)?["items"][0]["othersLastEventId"], "e1");
        assert!(clear(other, 3).is_err());
        assert_eq!(listed(other)?, 0);
        let text = "Question".into();
        chats.change_item(
            other,
            Uuid::new_v4(),
            None,
            Change::Comment { number, text },
        )?;
        assert_eq!(board(other)?["counts"]["unreadNeedsYou"], 1);
        assert_eq!(listed(other)?, 1);

        // Back at the first bot, the mark from before it left does not hide that question.
        give(other, 7, Assignee::Bot { bot_id: bot })?;
        assert_eq!(board(bot)?["items"][0]["othersLastEventId"], "e4");
        assert_eq!(listed(bot)?, 1);
        clear(bot, 4)?;
        assert_eq!(board(bot)?["counts"]["needsYou"], 0);
    }
    Ok(())
}
