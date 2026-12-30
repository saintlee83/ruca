//! Only disabled schedules, local owner comments and test turn records.
use super::*;
use crate::chat::{
    copies::{Changes, Upload},
    files,
};
use std::sync::Arc;

fn sample(name: &str, body: &[u8]) -> Upload {
    Upload {
        name: name.to_owned(),
        bytes: Arc::from(body),
    }
}

#[test]
fn a_comment_and_its_files_are_one_revision_and_never_start_a_chat() -> io::Result<()> {
    let (_temp, chats, bot, _) = fixture()?;
    let item = chats.change_item(
        bot.id,
        Uuid::new_v4(),
        None,
        Change::Add {
            chat: None,
            title: "Design".into(),
            description: "".into(),
            done_means: "".into(),
            status: Status::Planned,
        },
    )?;
    let request = Uuid::new_v4();
    let save = |files: &[Upload]| {
        chats.comment_with_files(
            bot.id,
            item.number,
            item.revision,
            request,
            "Read this".into(),
            files,
        )
    };
    let brief = || sample("brief.bin", b"%\0\xff");
    let bad = sample("../outside", b"oops");
    assert!(save(&[brief(), bad]).is_err());
    assert_eq!(
        chats.item_detail(bot.id, item.number, 0, 10)?.item.revision,
        item.revision
    );
    let receipt = save(&[brief()])?;
    assert_eq!(receipt.revision, item.revision + 1);
    assert_eq!(save(&[brief()])?.revision, receipt.revision);
    assert!(save(&[sample("brief.bin", b"changed")]).is_err());
    let detail = chats.item_detail(bot.id, item.number, 0, 10)?;
    assert_eq!(detail.item.status, "planned");
    let last = detail.events.last().unwrap();
    assert_eq!(last.files.len(), 1);
    assert_eq!(last.files[0].name(), "brief.bin");
    assert_eq!(chats.read_copy(&last.files[0])?, b"%\0\xff");
    assert!(!serde_json::to_string(&detail)?.contains("brief.bin"));
    let id = detail.item.chat.parse().map_err(io::Error::other)?;
    assert!(chats.queue_list(id)?.is_empty());
    assert!(chats.history(id, None, 1)?.is_empty());
    Ok(())
}

#[test]
fn an_automation_keeps_reviewed_bytes_and_each_run_gets_its_own_copy() -> io::Result<()> {
    let (_temp, chats, one, two) = fixture()?;
    let initial = [sample("원본.txt", b"version A")];
    let job = chats.save_schedule_with_files(
        Save::Create { enabled: false },
        Target::Bot(&one),
        ("Daily", "Review"),
        Timing::Interval(60),
        None,
        Some(Changes {
            keep: &[],
            attach: &initial,
        }),
    )?;
    let file = &job.files[0];
    assert_eq!(chats.read_copy(file)?, b"version A");
    assert!(
        chats
            .save_local_schedule(
                Save::Edit(&job),
                Target::Bot(&two),
                "Moved",
                "Review",
                Timing::Interval(60)
            )
            .is_err()
    );
    assert!(
        chats
            .save_local_schedule(
                Save::Propose(Some(&job)),
                Target::Bot(&one),
                "Proposed",
                "Review",
                Timing::Interval(60)
            )
            .is_err()
    );
    let terminal = Options {
        terminal: true,
        ..Options::default()
    };
    assert!(chats.set_schedule_options(job.id, &terminal).is_err());
    let reserve = |slot| -> io::Result<_> {
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        let (run, _) = chats.reserve_run(&job, slot, true)?;
        tx.commit().map_err(db_err)?;
        Ok(run)
    };
    let publish = |run: Uuid, chat: Uuid| -> io::Result<String> {
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        tx.execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,'queued',0)",
            params![chat.to_string(), Uuid::new_v4().to_string(), &job.prompt],
        )
        .map_err(db_err)?;
        let turn = tx.last_insert_rowid() as u64;
        let copies = chats.record_run_turn(run, chat, turn)?;
        let prompt = tx
            .query_row("SELECT prompt FROM turns WHERE number=?", [turn], |r| {
                r.get(0)
            })
            .map_err(db_err)?;
        tx.execute("UPDATE turns SET state='completed' WHERE number=?", [turn])
            .map_err(db_err)?;
        copies.commit(tx)?;
        Ok(prompt)
    };
    let first = reserve(1)?;
    // Persisting the turn can fail after the last file was placed.
    chats.db.execute_batch(
        "PRAGMA foreign_keys=ON;
         CREATE TABLE fixture_parent(id INTEGER PRIMARY KEY);
         CREATE TABLE fixture_child(id INTEGER REFERENCES fixture_parent(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER fail_commit AFTER INSERT ON schedule_run_turns
         BEGIN INSERT INTO fixture_child(id) VALUES(1); END;"
    ).map_err(db_err)?;
    assert!(publish(first, first).is_err());
    let path = chats
        .store
        .root
        .join(crate::chat::files::DIRECTORY)
        .join(first.to_string());
    assert!(std::fs::read_dir(&path)?.next().is_none());
    assert!(chats.attachments(first)?.is_empty());
    assert_eq!(chats.read_copy(file)?, b"version A");
    chats
        .db
        .execute_batch("DROP TRIGGER fail_commit")
        .map_err(db_err)?;
    let prompt = publish(first, first)?;
    let (text, files) = files::split(&prompt);
    assert_eq!(text, "Review");
    assert_eq!(files.len(), 1);
    assert_eq!(std::fs::read(&files[0].path)?, b"version A");
    std::fs::write(&files[0].path, "modified")?;
    let again = reserve(2)?;
    let copies = files::split(&publish(again, first)?).1;
    assert_ne!(files[0].id, copies[0].id);
    assert_eq!(std::fs::read(&copies[0].path)?, b"version A");
    assert_eq!(
        chats.verified_attachment(first, copies[0].id, 100)?.1,
        b"version A"
    );
    assert!(chats.attachments(again)?.is_empty());
    let stale = reserve(3)?;
    let changed = chats.save_schedule_with_files(
        Save::Edit(&job),
        Target::Bot(&one),
        ("Daily", "Review"),
        Timing::Interval(60),
        None,
        Some(Changes {
            keep: &[],
            attach: &[sample("원본.txt", b"version B")],
        }),
    )?;
    assert!(!job.same_definition(&changed));
    assert!(publish(stale, stale).is_err());
    assert!(chats.attachments(stale)?.is_empty());
    assert!(chats.read_copy(file).is_err());
    assert_eq!(chats.read_copy(&changed.files[0])?, b"version B");
    assert!(chats.delete_reviewed_schedule(&job).is_err());
    let approvals = || -> io::Result<u64> {
        chats
            .db
            .query_row(
                "SELECT (SELECT count(*) FROM schedule_copy_destinations)
             +(SELECT count(*) FROM schedule_copy_reviews)",
                [],
                |row| row.get(0),
            )
            .map_err(db_err)
    };
    assert_eq!(approvals()?, 4);
    chats.delete_reviewed_schedule(&changed)?;
    assert_eq!(approvals()?, 0);
    assert!(chats.read_copy(&changed.files[0]).is_err());
    // Past runs keep the exact version they received.
    assert_eq!(
        chats.verified_attachment(first, copies[0].id, 100)?.1,
        b"version A"
    );
    Ok(())
}

#[test]
fn a_new_bot_provider_does_not_inherit_file_consent() -> io::Result<()> {
    let (_tmp, chats, one, _) = fixture()?;
    let selected = [sample("notes.txt", b"Reviewed file")];
    let first = chats.save_schedule_with_files(
        Save::Create { enabled: true },
        Target::Bot(&one),
        ("Repeat", "Review"),
        Timing::Interval(60),
        None,
        Some(Changes {
            keep: &[],
            attach: &selected,
        }),
    )?;
    assert!(!first.files_need_review);
    let previous = chats.bot(one.id)?;
    let edit = crate::chat::bots::agent::Edit {
        bot: one.id,
        revision: previous.role.revision()?,
        agent: previous.provider,
        role: previous.role,
        provider: Provider::Claude,
        settings: Default::default(),
    };
    let changed = chats.review_bot_agent(&edit)?;
    assert_eq!(changed.automations, ["Repeat"]);
    chats.switch_bot_agent(&edit, &changed, None)?;
    let pending = chats.schedule_by_id(first.id)?;
    assert!(!pending.enabled && pending.files_need_review);
    assert!(chats.set_schedule_enabled(first.id, true).is_err());
    assert!(chats.review_run_copies(&pending, Uuid::new_v4()).is_err());
    let new = BotTarget::capture(&chats.bot(one.id)?)?;
    let reviewed = chats.save_schedule_with_files(
        Save::Edit(&pending),
        Target::Bot(&new),
        ("Repeat", "Review"),
        Timing::Interval(60),
        None,
        Some(Changes {
            keep: &pending.files,
            attach: &[],
        }),
    )?;
    assert!(!reviewed.files_need_review);
    assert_eq!(chats.read_copy(&reviewed.files[0])?, b"Reviewed file");
    Ok(())
}

#[test]
fn deleting_a_bot_names_its_copies_and_refuses_even_a_same_named_replacement() -> io::Result<()> {
    let (_tmp, chats, bot, _) = fixture()?;
    let item = chats.change_item(
        bot.id,
        Uuid::new_v4(),
        None,
        Change::Add {
            chat: None,
            title: "Reply".into(),
            description: String::new(),
            done_means: String::new(),
            status: Status::Planned,
        },
    )?;
    chats.comment_with_files(
        bot.id,
        item.number,
        item.revision,
        Uuid::new_v4(),
        "Attached".into(),
        &[sample("note.txt", b"comment")],
    )?;
    let save = |action, body: &[u8]| {
        chats.save_schedule_with_files(
            action,
            Target::Bot(&bot),
            ("Repeat", "Review"),
            Timing::Interval(60),
            None,
            Some(Changes {
                keep: &[],
                attach: &[sample("notes.txt", body)],
            }),
        )
    };
    let original = save(Save::Create { enabled: false }, b"one")?;
    let shown = chats.review_bot_deletion(bot.id)?;
    assert_eq!(shown.saved_copies.len(), 2);
    assert!(shown.saved_copies[0].starts_with("note.txt · 7 bytes · "));
    assert!(shown.saved_copies[1].starts_with("notes.txt · 3 bytes · "));
    let current = save(Save::Edit(&original), b"two")?;
    assert!(chats.delete_bot(bot.id, &shown).is_err());
    assert_eq!(chats.read_copy(&current.files[0])?, b"two");
    let confirmed = chats.review_bot_deletion(bot.id)?;
    chats.delete_bot(bot.id, &confirmed)?;
    assert!(chats.read_copy(&current.files[0]).is_err());
    let remaining: u64 = chats
        .db
        .query_row("SELECT count(*) FROM owner_file_copies", [], |r| r.get(0))
        .map_err(db_err)?;
    assert_eq!(remaining, 0);
    Ok(())
}
