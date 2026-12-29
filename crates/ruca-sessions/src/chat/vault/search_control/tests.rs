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
    for off in [true, false] {
        chats.configure_vault_search(true)?;
        let mut steps = 0;
        assert!(!chats.index_messages(|_, _| {
            steps += 1;
            if off {
                other.configure_vault_search(false).unwrap();
            } else {
                other.clear_search_index().unwrap();
            }
            true
        })?);
        assert_eq!(steps, 1);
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
