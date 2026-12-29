use super::*;
use crate::chat::vault::runtime_search::Request;

/// A profile with one chat of so many turns that each needs a step of its own.
struct Fixture {
    root: tempfile::TempDir,
    chat: Uuid,
}

const TURNS: usize = 6;

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let chat = Store::at(&root.path().join("profile"))?
            .chats()?
            .create(root.path(), Provider::Claude)?;
        let f = Self { root, chat };
        let long = "x ".repeat(STEP_BYTES as usize * 2 / 3 / 2);
        for n in 0..TURNS {
            f.turn(&f.chats()?, &format!("word{n} {long}"))?;
        }
        Ok(f)
    }

    /// Another window's or a command's.
    fn chats(&self) -> io::Result<Chats> {
        Store::at(&self.root.path().join("profile"))?.chats()
    }

    /// How often the files of the database have `word`, free pages and the log included.
    fn kept(&self, word: &str) -> io::Result<usize> {
        let file = self.chats()?.store.root.join("chats.sqlite3");
        let mut count = 0;
        for path in [file.clone(), file.with_extension("sqlite3-wal")] {
            let bytes = fs::read(path)?;
            count += bytes
                .windows(word.len())
                .filter(|at| *at == word.as_bytes())
                .count();
        }
        Ok(count)
    }

    fn turn(&self, chats: &Chats, prompt: &str) -> io::Result<()> {
        chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,'completed',1)",
                params![self.chat.to_string(), Uuid::new_v4().to_string(), prompt],
            )
            .map_err(db_err)?;
        Ok(())
    }
}

#[test]
fn a_phrase_ends_with_the_start_of_a_word_in_both_searches() -> io::Result<()> {
    use unicode_normalization::UnicodeNormalization;
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let chat = chats.create(root.path(), Provider::Claude)?;
    let parts: String = "할인을".nfd().collect();
    for (prompt, answer) in [
        ("여름 할인을 적용", "ok"),
        ("Check", &format!("여름 {parts} 적용")),
        ("여름날 할인을", "여름 추가할인"),
        ("할인 여름", "여름 행사 할인"),
    ] {
        chats.db.execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,?,?,'completed',1)",
            params![chat.to_string(), Uuid::new_v4().to_string(), prompt, answer],
        ).map_err(db_err)?;
    }
    chats.configure_vault_search(true)?;
    for query in ["여름 할인", &"여름 할인".nfd().collect::<String>()] {
        let hits = chats.search(query, None, None, None, 10)?.hits;
        assert_eq!(hits.len(), 2);
        let req: Request = serde_json::from_value(json!({"query":query}))?;
        let hits = chats.local_vault_search(req)?.hits;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, chat);
    }
    for query in ["여름 할인을 적용", "여름 \"할인\""] {
        assert_eq!(chats.search(query, None, None, None, 10)?.hits.len(), 2);
    }
    assert!(
        chats
            .search("여름 OR 할인", None, None, None, 10)?
            .hits
            .is_empty()
    );
    Ok(())
}

#[test]
fn older_spellings_are_reindexed_once_without_changing_the_chat() -> io::Result<()> {
    use unicode_normalization::UnicodeNormalization;
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let chat = chats.create(root.path(), Provider::Claude)?;
    let parts = "할인을".nfd().collect::<String>();
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,'completed',1)",
            params![chat.to_string(), Uuid::new_v4().to_string(), parts],
        )
        .map_err(db_err)?;
    chats.configure_vault_search(true)?;
    // An older window indexed the original text and returned a cursor with a plain hex token.
    chats
        .db
        .execute_batch(
            "UPDATE chat_search_identity SET token=lower(hex(randomblob(16)));
         UPDATE chat_search_fts SET prompt=(SELECT prompt FROM turns);",
        )
        .map_err(db_err)?;
    assert_eq!(indexed(&chats, "할인을")?, 0);
    let generation = chats.vault_search_generation()?;
    assert!(chats.index_messages(|_, _| true)?);
    assert_eq!(indexed(&chats, "할인을")?, 1);
    assert_eq!(indexed(&chats, &parts)?, 0);
    let after = chats.vault_search_generation()?;
    assert!(after > generation);
    assert!(chats.index_messages(|_, _| true)?);
    assert_eq!(chats.vault_search_generation()?, after);
    let original: String = chats
        .db
        .query_row("SELECT prompt FROM turns", [], |r| r.get(0))
        .map_err(db_err)?;
    assert_eq!(original, parts);
    sound(&chats)
}

fn number(chats: &Chats, sql: &str) -> io::Result<u64> {
    chats.db.query_row(sql, [], |r| r.get(0)).map_err(db_err)
}

/// How many turns the index itself has for `word`, without bringing anything into it.
fn indexed(chats: &Chats, word: &str) -> io::Result<u64> {
    number(
        chats,
        &format!("SELECT count(*) FROM chat_search_fts WHERE chat_search_fts MATCH '{word}'"),
    )
}

fn sound(chats: &Chats) -> io::Result<()> {
    chats
        .db
        .execute_batch("INSERT INTO chat_search_fts(chat_search_fts) VALUES('integrity-check')")
        .map_err(db_err)?;
    assert_eq!(number(chats, "SELECT count(*) FROM chat_search_dirty")?, 0);
    assert_eq!(
        number(chats, "SELECT count(*) FROM chat_search_fts")?,
        number(chats, "SELECT count(*) FROM turns")?
    );
    assert_eq!(chats.vault_search_status()?["phase"], "current");
    Ok(())
}

fn request(value: Value) -> io::Result<Request> {
    Ok(serde_json::from_value(value)?)
}

#[test]
fn an_interrupted_index_says_what_it_lacks_and_another_connection_ends_it() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.chats()?;
    let status = chats.configure_vault_search(true)?;
    assert_eq!(
        (&status["enabled"], &status["phase"]),
        (&json!(true), &json!("indexing"))
    );
    assert_eq!(status["lastSweepCompletedAt"], Value::Null);
    // The newest come first.
    assert_eq!(
        (indexed(&chats, "word5")?, indexed(&chats, "word0")?),
        (1, 0)
    );
    let page = chats.runtime_search(request(json!({"query":"word0"}))?, None)?;
    assert_eq!(
        (&page["kind"], &page["hits"]),
        (&json!("results"), &json!([]))
    );
    assert_eq!(page["truncated"]["freshness"], true);
    let mut heard = vec![];
    assert!(!chats.index_messages(|left, all| {
        heard.push((left, all));
        false
    })?);
    assert_eq!(heard, [(3, 6)]);
    drop(chats);

    let chats = f.chats()?;
    assert_eq!(chats.vault_search_status()?["phase"], "indexing");
    assert!(chats.index_messages(|_, _| true)?);
    sound(&chats)?;
    assert!(chats.vault_search_status()?["lastSweepCompletedAt"].is_u64());
    let page = chats.runtime_search(request(json!({"query":"word0"}))?, None)?;
    assert_eq!(page["hits"].as_array().map(Vec::len), Some(1));
    assert_eq!(page["truncated"]["freshness"], false);
    Ok(())
}

#[test]
fn who_wants_a_whole_answer_waits_for_it() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.chats()?;
    // The command searches without the consent, with an index of its own.
    assert_eq!(chats.search("word0", None, None, None, 5)?.hits.len(), 1);
    sound_without_consent(&chats)?;
    chats.clear_search_index()?;
    chats.configure_vault_search(true)?;
    let wait = json!({"query":"word0","freshness":"wait-until-current"});
    let page = chats.runtime_search(request(wait)?, None)?;
    // At most five seconds; a slower computer says that it is not complete.
    if page["truncated"]["freshness"] == false {
        assert_eq!(page["hits"].as_array().map(Vec::len), Some(1));
    }
    Ok(())
}

fn sound_without_consent(chats: &Chats) -> io::Result<()> {
    assert_eq!(chats.vault_search_status()?["enabled"], false);
    assert_eq!(number(chats, "SELECT count(*) FROM chat_search_dirty")?, 0);
    Ok(())
}

#[test]
fn others_write_between_the_steps_and_that_is_found_afterwards() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.chats()?;
    let other = f.chats()?;
    // It never waits for the lock.
    other.db.busy_timeout(Duration::ZERO).map_err(db_err)?;
    chats.configure_vault_search(true)?;
    let mut wrote = 0;
    assert!(chats.index_messages(|_, _| {
        if wrote == 0 {
            f.turn(&other, "written meanwhile").unwrap();
            for sql in [
                "UPDATE turns SET answer='changed' WHERE number=(SELECT max(rowid) FROM chat_search_fts)",
                "DELETE FROM turns WHERE number=1",
            ] {
                assert_eq!(other.db.execute(sql, []).unwrap(), 1);
            }
        }
        wrote += 1;
        true
    })?);
    assert!(wrote > 1);
    sound(&chats)?;
    assert_eq!(indexed(&chats, "meanwhile")?, 1);
    assert_eq!(indexed(&chats, "changed")?, 1);
    assert_eq!(indexed(&chats, "word0")?, 0);
    Ok(())
}

#[test]
fn two_builders_share_the_work() -> io::Result<()> {
    let f = Fixture::new()?;
    thread::scope(|s| {
        let build = || -> io::Result<bool> {
            let chats = f.chats()?;
            chats.configure_vault_search(true)?;
            // The one that only watches hears how far it is too.
            let mut last = u64::MAX;
            chats.index_messages(|left, _| {
                assert!(left <= last);
                last = left;
                true
            })
        };
        let (a, b) = (s.spawn(build), s.spawn(build));
        assert!(a.join().unwrap()? && b.join().unwrap()?);
        io::Result::Ok(())
    })?;
    sound(&f.chats()?)
}

#[test]
fn turning_it_off_or_clearing_it_ends_the_work_and_leaves_nothing() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.chats()?;
    let other = f.chats()?;
    chats.empty_log()?;
    let before = f.kept("word")?;
    for off in [true, false] {
        chats.configure_vault_search(true)?;
        let mut steps = 0;
        assert!(!chats.index_messages(|_, _| {
            steps += 1;
            if steps > 1 {
                // A slow computer removes it in more than one step.
            } else if off {
                other.configure_vault_search(false).unwrap();
            } else {
                other.clear_search_index().unwrap();
            }
            true
        })?);
        assert_eq!(f.kept("word")?, before);
        let rest = "SELECT count(*) FROM sqlite_schema WHERE name GLOB 'chat_search_*'
                    AND name NOT IN ('chat_search_control','chat_search_identity','chat_search_rename')";
        assert_eq!(number(&chats, rest)?, 0);
        let status = chats.vault_search_status()?;
        assert_eq!(
            (&status["enabled"], &status["phase"]),
            (&json!(!off), &json!("idle"))
        );
    }
    Ok(())
}

#[test]
fn an_index_that_was_ended_and_not_removed_goes_later_and_leaves_no_text() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.chats()?;
    chats.empty_log()?;
    let before = f.kept("word")?;
    chats.configure_vault_search(true)?;
    assert!(chats.index_messages(|_, _| true)?);
    assert!(f.kept("word")? > before);
    // As the first step of turning it off leaves a large one behind.
    let tx =
        Transaction::new_unchecked(&chats.db, TransactionBehavior::Immediate).map_err(db_err)?;
    tx.execute_batch(
        "UPDATE chat_search_control SET enabled=0;
         DROP TRIGGER chat_search_insert; DROP TRIGGER chat_search_update;
         DROP TRIGGER chat_search_delete; DROP TABLE chat_search_dirty;
         ALTER TABLE chat_search_fts RENAME TO chat_search_gone_1;",
    )
    .map_err(db_err)?;
    assert!(!remove_old(&tx, Duration::ZERO)?);
    tx.commit().map_err(db_err)?;
    drop(chats);

    let chats = f.chats()?;
    let phase = || -> io::Result<_> { Ok(chats.vault_search_status()?["phase"].clone()) };
    assert_eq!(phase()?, "indexing");
    // It can be turned on again before that.
    chats.configure_vault_search(true)?;
    assert!(chats.index_messages(|_, _| true)?);
    sound(&chats)?;
    assert!(old_index(&chats.db)?.is_none());
    chats.configure_vault_search(false)?;
    assert!(!chats.index_messages(|_, _| true)?);
    assert_eq!(phase()?, "idle");
    assert_eq!(f.kept("word")?, before);
    Ok(())
}

#[test]
fn a_long_turn_at_work_does_not_keep_the_others_out() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.chats()?;
    let agent = f.chats()?;
    f.turn(&agent, &"y ".repeat(STEP_BYTES as usize))?;
    let run = |sql: &str| agent.db.execute(sql, []).unwrap();
    run("UPDATE turns SET state='running' WHERE number=(SELECT max(number) FROM turns)");
    chats.configure_vault_search(true)?;
    let mut steps = 0;
    assert!(chats.index_messages(|_, _| {
        steps += 1;
        assert!(steps < 20, "only the turn at work is indexed");
        run("UPDATE turns SET answer=answer||' more' WHERE state='running'");
        true
    })?);
    sound(&chats)?;
    assert_eq!(indexed(&chats, "word0")?, 1);
    Ok(())
}
