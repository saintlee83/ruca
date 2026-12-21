use super::*;
use std::sync::Barrier;

fn fixture() -> io::Result<(tempfile::TempDir, Chats, Uuid)> {
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let bot = register(&chats, temp.path())?;
    Ok((temp, chats, bot))
}

fn register(chats: &Chats, path: &std::path::Path) -> io::Result<Uuid> {
    chats.register_bot(
        path,
        Provider::Claude,
        bots::Role {
            name: "Team".into(),
            purpose: "Review".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )
}

fn change(chats: &Chats, bot: Uuid, action: Change) -> io::Result<Receipt> {
    chats.change_item(bot, Uuid::new_v4(), None, action)
}
fn status(number: u64, status: Status) -> Change {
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
fn ask(chats: &Chats, bot: Uuid, title: &str) -> io::Result<u64> {
    let number = change(
        chats,
        bot,
        Change::Add {
            chat: None,
            title: title.into(),
            description: "private".into(),
            done_means: String::new(),
            status: Status::Planned,
        },
    )?
    .number;
    change(chats, bot, status(number, Status::NeedsYou))?;
    Ok(number)
}
fn board(chats: &Chats, bot: Uuid) -> io::Result<Value> {
    chats.owner_board(bot, &[], false, None, 25)
}

#[test]
fn read_clear_and_unread_change_only_activity_and_survive_restart() -> io::Result<()> {
    let (temp, chats, bot) = fixture()?;
    let number = ask(&chats, bot, "Read this")?;
    let original = chats.owner_item(bot, number, None, 50)?;
    let before = board(&chats, bot)?;
    assert_eq!(before["items"][0]["othersLastEventId"], "e2");
    assert_eq!(before["counts"]["unreadNeedsYou"], 1);
    assert!(!bots::inbox::has(&chats.db, "bot_item_activity_state")?);
    let mark = |p: Value| chats.mark_owner_items(bot, p, &[], None);
    let read = mark(json!({"1":{"seen":2}}))?;
    assert_eq!(read, mark(json!({"1":{"seen":2}}))?);
    let page = board(&chats, bot)?;
    assert_eq!(page["counts"]["needsYou"], 1);
    assert_eq!(page["counts"]["unreadNeedsYou"], 0);
    assert_eq!(page["items"][0]["unread"], false);
    chats.board_opened(bot, 2)?;
    mark(json!({"1":{"unread":2}}))?;
    assert_eq!(board(&chats, bot)?["counts"]["unreadNeedsYou"], 1);
    let hidden = mark(json!({"1":{"cleared":2}}))?;
    assert!(hidden["marks"]["1"].get("unread").is_none());
    drop(chats);
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let current = board(&chats, bot)?;
    assert_eq!(current["boardRevision"], before["boardRevision"]);
    assert_eq!(current["counts"]["open"], 1);
    assert_eq!(current["counts"]["needsYou"], 0);
    assert_eq!(current["items"][0]["cleared"], true);
    assert_eq!(chats.owner_item(bot, number, None, 50)?, original);
    let list = |all| chats.items(bot, None, Some(Status::NeedsYou), all, None, 1);
    assert!(list(false)?.items.is_empty());
    assert_eq!(list(true)?.items.len(), 1);
    change(
        &chats,
        bot,
        Change::OwnerComment {
            number,
            text: "Owner's reply".into(),
        },
    )?;
    let reply = board(&chats, bot)?;
    assert_eq!(reply["items"][0]["lastEventId"], "e3");
    assert_eq!(reply["items"][0]["othersLastEventId"], "e2");
    assert_eq!(reply["counts"]["needsYou"], 0);
    change(
        &chats,
        bot,
        Change::Comment {
            number,
            text: "Follow-up".into(),
        },
    )?;
    let follow = board(&chats, bot)?;
    assert_eq!(follow["items"][0]["othersLastEventId"], "e4");
    assert_eq!(follow["items"][0]["cleared"], false);
    assert_eq!(follow["counts"]["unreadNeedsYou"], 1);
    assert_eq!(list(false)?.items[0].number, number);
    assert!(chats.work(bot, 10)?.is_empty());
    Ok(())
}

#[test]
fn a_clear_cursor_is_bounded_and_snooze_or_new_activity_is_verified_before_pruning()
-> io::Result<()> {
    let (_temp, chats, bot) = fixture()?;
    let one = ask(&chats, bot, "First")?;
    let two = ask(&chats, bot, "Second")?;
    let view = chats.mark_owner_items(bot, json!({"2":{"unread":4}}), &[], Some("e2"))?;
    assert_eq!(view["clearedThrough"], "e2");
    assert_eq!(board(&chats, bot)?["counts"]["needsYou"], 1);
    let page = chats.items(bot, None, Some(Status::NeedsYou), false, None, 1)?;
    assert_eq!(page.items[0].number, two);
    assert_eq!(page.next_before, None);
    let prune = || chats.mark_owner_items(bot, json!({}), &["2".into()], None);
    assert_eq!(prune()?["marks"]["2"]["unread"], 4);
    chats.change_item(
        bot,
        Uuid::new_v4(),
        Some(2),
        Change::Snooze {
            number: two,
            until: Some(now() + 60_000),
        },
    )?;
    assert_eq!(prune()?["marks"], json!({}));
    assert_eq!(board(&chats, bot)?["counts"]["needsYou"], 0);
    chats.change_item(
        bot,
        Uuid::new_v4(),
        Some(3),
        Change::Snooze {
            number: two,
            until: None,
        },
    )?;
    let lower = chats.mark_owner_items(bot, json!({}), &[], Some("1"))?;
    assert_eq!(lower["clearedThrough"], "e2");
    let cap = chats.mark_owner_items(bot, json!({}), &[], Some("e9999"))?;
    assert_eq!(cap["clearedThrough"], "e6");
    assert_eq!(board(&chats, bot)?["counts"]["needsYou"], 0);
    change(
        &chats,
        bot,
        Change::Comment {
            number: one,
            text: "New activity".into(),
        },
    )?;
    assert_eq!(board(&chats, bot)?["counts"]["needsYou"], 1);
    let fresh = chats.mark_owner_items(bot, json!({"1":{"seen":7}}), &["1".into()], None)?;
    assert_eq!(fresh["marks"]["1"]["seen"], 7);
    change(&chats, bot, status(one, Status::Done))?;
    let pruned = chats.mark_owner_items(bot, json!({}), &["1".into()], None)?;
    assert_eq!(pruned["marks"], json!({}));
    Ok(())
}

#[test]
fn concurrent_older_marks_do_not_overwrite_a_newer_read_clear_or_manual_unread() -> io::Result<()> {
    let (temp, chats, bot) = fixture()?;
    let number = ask(&chats, bot, "Question")?;
    change(
        &chats,
        bot,
        Change::Comment {
            number,
            text: "First change".into(),
        },
    )?;
    let profile = temp.path().join("profile");
    let a = Store::at(&profile)?.chats()?;
    let b = Store::at(&profile)?.chats()?;
    let sync = Barrier::new(2);
    let apply = |client: Chats, patch: Value| {
        sync.wait();
        client.mark_owner_items(bot, patch, &[], None)
    };
    std::thread::scope(|scope| -> io::Result<()> {
        let old = scope.spawn(|| apply(a, json!({"1":{"seen":2,"cleared":2}})));
        let fresh = scope.spawn(|| apply(b, json!({"1":{"seen":3,"unread":3}})));
        old.join().unwrap()?;
        fresh.join().unwrap()?;
        Ok(())
    })?;
    let state = chats.mark_owner_items(bot, json!({}), &[], None)?;
    assert_eq!(
        state["marks"]["1"],
        json!({"seen":3,"cleared":2,"unread":3})
    );
    assert_eq!(board(&chats, bot)?["counts"]["unreadNeedsYou"], 1);
    let clear = chats.mark_owner_items(bot, json!({"1":{"cleared":3}}), &[], None)?;
    assert_eq!(clear["marks"]["1"], json!({"seen":3,"cleared":3}));
    assert_eq!(board(&chats, bot)?["boardRevision"], 3);
    assert_eq!(
        chats.owner_item(bot, number, None, 10)?["events"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    Ok(())
}

#[test]
fn cross_bot_wrong_item_future_and_malformed_writes_are_atomic() -> io::Result<()> {
    let (temp, chats, bot) = fixture()?;
    let other = register(&chats, temp.path())?;
    ask(&chats, bot, "a")?;
    ask(&chats, other, "other")?;
    ask(&chats, bot, "b")?;
    let mark = |p: Value| chats.mark_owner_items(bot, p, &[], None);
    for p in [
        json!({"1":{"seen":2},"2":{"cleared":2}}),
        json!({"1":{"cleared":4}}),
        json!({"3":{"seen":2}}),
        json!({"1":{"seen":0}}),
        json!({"1":{"unread":99}}),
        json!({"1":{"invalid":2}}),
        json!({"1":{"cleared":true}}),
        json!({"01":{"seen":2}}),
    ] {
        assert!(mark(p).is_err());
    }
    assert_eq!(mark(json!({}))?["marks"], json!({}));
    assert_eq!(board(&chats, other)?["counts"]["needsYou"], 1);
    assert!(
        chats
            .mark_owner_items(bot, json!({}), &[], Some("e-1"))
            .is_err()
    );
    let clear = mark(json!({"3":{"cleared":4}}))?;
    assert_eq!(clear["marks"]["3"]["cleared"], 4);
    let first = chats.items(bot, None, Some(Status::NeedsYou), false, None, 1)?;
    assert_eq!(first.items[0].number, 1);
    assert_eq!(first.next_before, None);
    assert_eq!(mark(json!({"3":null}))?["marks"], json!({}));
    assert_eq!(board(&chats, bot)?["counts"]["needsYou"], 2);
    Ok(())
}

#[test]
fn mark_storage_keeps_new_writes_and_eviction_prefers_old_read_only_marks() {
    let mut stored = Marks::new();
    for i in 1..=502u64 {
        stored.insert(
            i,
            Mark {
                seen: Some(i),
                cleared: (i == 1).then_some(i),
                unread: (i == 2).then_some(i),
            },
        );
    }
    trim(&mut stored, &BTreeSet::from([3]));
    assert_eq!(stored.len(), LIMIT);
    for k in [1u64, 2, 3, 6] {
        assert!(stored.contains_key(&k));
    }
    assert!(!stored.contains_key(&4) && !stored.contains_key(&5));
}
