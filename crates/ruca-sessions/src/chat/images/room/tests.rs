use super::super::{LEFT_FREE, STANDARD, store, tests};
use super::*;
use crate::{
    Uuid,
    chat::{Chats, Provider, Turn, kept::Known, steps::Step},
};
use base64::Engine;
use serde_json::json;

/// A chat with two turns that are over, 1 and 2, and another where turn 3 runs.
struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
    chat: Uuid,
    runs: Uuid,
    picture: Vec<u8>,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        attachments::DISK.set(Some(u64::MAX));
        let root = tempfile::tempdir()?;
        let (chats, _, runs) = tests::turn(root.path())?;
        let chat = chats.create(root.path(), Provider::Claude)?;
        let picture = STANDARD.decode(tests::png()).unwrap();
        let f = Self {
            root,
            chats,
            chat,
            runs,
            picture,
        };
        f.sql("UPDATE turns SET number=3");
        f.turn(1, chat, 100);
        f.turn(2, chat, 200);
        Ok(f)
    }

    fn sql(&self, sql: &str) {
        self.chats.db.execute_batch(sql).expect(sql);
    }

    fn turn(&self, number: u64, chat: Uuid, created: u64) {
        let session = Uuid::new_v4();
        self.sql(&format!(
            "INSERT INTO turns(number,chat,session,prompt,state,created,finished)
             VALUES({number},'{chat}','{session}','','completed',{created},{created})"
        ));
    }

    fn picture(&self, chat: Uuid, at: u64) -> io::Result<Uuid> {
        let id = attachments::store(&self.chats.db, chat, "Tool image.png", &self.picture)?;
        let sql = "UPDATE chat_attachments SET updated=? WHERE id=?";
        let place = params![at, id.to_string()];
        assert_eq!(self.chats.db.execute(sql, place).map_err(db_err)?, 1);
        Ok(id)
    }

    fn set(&self, turn: u64, steps: &Value) {
        let sql = "UPDATE turns SET steps=? WHERE number=?";
        let place = params![steps.to_string(), turn];
        assert_eq!(self.chats.db.execute(sql, place).unwrap(), 1);
    }

    fn told(&self, turn: u64) -> String {
        let sql = "SELECT steps FROM turns WHERE number=?";
        (self.chats.db)
            .query_row(sql, [turn], |r| r.get(0))
            .unwrap()
    }

    fn steps(&self, turn: u64) -> Vec<Step> {
        serde_json::from_str(&self.told(turn)).unwrap()
    }

    /// The pictures and files there are, the oldest first.
    fn left(&self) -> Vec<Uuid> {
        let read = |table: &str, sort: &str| -> Vec<String> {
            let sql = format!("SELECT DISTINCT id FROM {table} ORDER BY {sort}");
            let mut q = self.chats.db.prepare(&sql).unwrap();
            let ids = q.query_map([], |r| r.get(0)).unwrap();
            ids.collect::<Result<_, _>>().unwrap()
        };
        // Their bytes went with them.
        let table = "chat_attachments";
        assert_eq!(read(table, "id"), read("chat_attachment_chunks", "id"));
        let ids = read(table, "rowid").into_iter();
        ids.map(|id| id.parse().unwrap()).collect()
    }

    /// Keeps a new picture where that is `over` too many.
    fn new_one(&self, over: u64) -> io::Result<Uuid> {
        let size = self.picture.len() as u64;
        let limit = attachments::stored(&self.chats.db)? + size - over * size;
        self.within(limit)
    }

    fn within(&self, limit: u64) -> io::Result<Uuid> {
        store(&self.chats.db, self.runs, &tests::png(), TOOL, Some(limit))
    }
}

fn shot(ids: &[Uuid]) -> Value {
    json!([{"action":"Called","target":"shot","returned":ids}])
}

#[test]
fn the_oldest_of_all_chats_go_and_their_steps_say_so() -> io::Result<()> {
    let f = Fixture::new()?;
    let other = f.chats.create(f.root.path(), Provider::Codex)?;
    f.turn(4, other, 110);
    f.turn(5, other, 300);
    let (first, beside) = (f.picture(f.chat, 101)?, f.picture(other, 111)?);
    let (second, inner) = (f.picture(f.chat, 112)?, f.picture(f.chat, 113)?);
    let (latest, last) = (f.picture(f.chat, 201)?, f.picture(other, 301)?);
    f.set(
        1,
        &json!([
            {"action":"Called","target":"shot","returned":[first, second],"newer":{"a":[1]}},
            {"action":"Started agent","target":"","agent":{"name":"a","prompt":{"text":""},
                "state":"completed","answer":{"text":""},"steps":[
                    {"action":"Called","target":"","returned":[inner],"withheld":"Image not shown: large"}]}}]),
    );
    f.set(4, &shot(&[beside]));
    f.set(2, &shot(&[latest]));
    f.set(5, &shot(&[last]));
    let mut known = Known::default();
    let mut look = |turns: &[Turn]| f.chats.history_again(&mut known, turns, f.chat, None, 9);
    let shown = look(&[])?;

    // Where there is room, nothing goes.
    let new = f.new_one(0)?;
    assert_eq!(f.left(), [first, beside, second, inner, latest, last, new]);
    let newer = f.new_one(1)?;
    assert_eq!(f.left(), [beside, second, inner, latest, last, new, newer]);
    let step = f.steps(1).remove(0);
    assert_eq!(step.returned, [second]);
    assert_eq!(step.withheld.as_deref(), Some(ONE));
    // A window that shows the turn already sees it.
    let shown = look(&shown)?;
    assert_eq!(shown[0].steps, f.steps(1));
    // One that needs a little more than the room of one takes that of two.
    f.within(attachments::stored(&f.chats.db)? - 1)?;
    assert_eq!(f.left()[..3], [inner, latest, last]);
    let step = f.steps(1).remove(0);
    assert!(step.returned.is_empty());
    assert_eq!(step.withheld.as_deref(), Some(SEVERAL));
    assert_eq!(f.steps(4)[0].withheld.as_deref(), Some(ONE));
    let shown = look(&shown)?;
    f.new_one(1)?;
    let steps = f.steps(1);
    let inside = &steps[1].agent.as_ref().unwrap().steps[0];
    let both = format!("Image not shown: large\n{ONE}");
    assert_eq!((inside.returned.len(), &inside.withheld), (0, &Some(both)));
    assert_eq!(look(&shown)?[0].steps, steps);
    // What a newer Ruca wrote there stays.
    assert!(f.told(1).contains(r#""newer":{"a":[1]}"#));

    // Those of the latest turns stay, and those of the turn that runs. The new one does not.
    let (left, before) = (f.left(), (f.told(2), f.told(5)));
    assert_eq!(left[..2], [latest, last]);
    let refused = f.new_one(1).unwrap_err().to_string();
    assert!(
        refused.contains("take 1 GB, and there is no older"),
        "{refused}"
    );
    assert_eq!((f.left(), (f.told(2), f.told(5))), (left, before));
    // One that the agent made is kept all the same, and costs no other.
    store(&f.chats.db, f.runs, &tests::png(), "Generated image", None)?;
    Ok(())
}

#[test]
fn what_is_not_only_a_tool_s_stays() -> io::Result<()> {
    // Each: what is so while the picture stays, and what is different when it goes.
    let named =
        r#"UPDATE turns SET steps='[{"action":"","target":"","returned":["ID"]}]' WHERE number=1"#;
    for (stays, goes) in [
        // The user's own file of that name, which no tool gave back, whatever a step says of it.
        ("UPDATE turns SET steps='[]'", named),
        (
            r#"UPDATE turns SET steps='[{"action":"","target":"\"returned\":[\"ID\"]"}]' WHERE number=1"#,
            named,
        ),
        (
            r#"UPDATE turns SET steps='[{"action":"","target":"","input":{"returned":["ID"]}}]' WHERE number=1"#,
            named,
        ),
        (
            r#"UPDATE turns SET steps='[{"action":"","target":"","image":"ID","returned":[]}]' WHERE number=1"#,
            named,
        ),
        (r#"UPDATE turns SET steps='[{"returned":["ID"]}' WHERE number=1"#, named),
        // One of another name.
        (
            "UPDATE chat_attachments SET name='Generated image.png'",
            "UPDATE chat_attachments SET name='Tool image.jpg'",
        ),
        (
            "UPDATE chat_attachments SET ready=0,updated=unixepoch()*1000;
             UPDATE turns SET created=(unixepoch()+60)*1000 WHERE number=2",
            "UPDATE chat_attachments SET ready=1",
        ),
        // One of a message, by its ID or by the line about its copy.
        (
            r#"UPDATE turns SET image_ids='["ID"]' WHERE number=1"#,
            "UPDATE turns SET image_ids='[]'",
        ),
        (
            "UPDATE turns SET prompt='chat-files/CHAT/ID/a.png' WHERE number=2",
            "UPDATE turns SET prompt=''",
        ),
        (
            r#"INSERT INTO chat_prompts(id,chat,prompt,revision,created,image_ids)
                VALUES('q','CHAT','',1,1,'["ID"]')"#,
            "DELETE FROM chat_prompts",
        ),
        (
            r#"INSERT INTO chat_steers(id,chat,session,prompt,revision,created,image_ids)
                VALUES('q','CHAT','s','',1,1,'["ID"]')"#,
            "DELETE FROM chat_steers",
        ),
        (
            r#"UPDATE turns SET steps='[{"action":"","target":"","steer":{"images":["ID"],"after":0}}]'
                WHERE number=2"#,
            "UPDATE turns SET steps='[]' WHERE number=2",
        ),
        // One of an answer, of a draft, and of a fork's agent.
        (
            "INSERT INTO chat_asks(item,chat,session,created,label,state,said)
                SELECT 'i','CHAT',session,1,'','done','chat-files/CHAT/ID/a.png' FROM turns WHERE number=2",
            "DELETE FROM chat_asks",
        ),
        (
            "INSERT INTO chat_unsent_files VALUES('ID',1)",
            "DELETE FROM chat_unsent_files",
        ),
        (
            "INSERT INTO chat_fork_files VALUES('own','CHAT','ID')",
            "DELETE FROM chat_fork_files",
        ),
        (
            "INSERT INTO chat_fork_files VALUES('ID','CHAT','from')",
            "DELETE FROM chat_fork_files",
        ),
        // One that a rewind took away, which can be undone.
        (
            "UPDATE chat_attachments SET chat='AWAY'; UPDATE turns SET chat='AWAY' WHERE number<3",
            "UPDATE chat_attachments SET chat='CHAT'; UPDATE turns SET chat='CHAT' WHERE number<3",
        ),
        // One of the latest turn, also where the clock was set back meanwhile, and of one that runs.
        (
            "UPDATE turns SET chat='' WHERE number=2",
            "UPDATE turns SET chat='CHAT' WHERE number=2",
        ),
        (
            "UPDATE turns SET chat='' WHERE number=2; UPDATE chat_attachments SET updated=0",
            "UPDATE turns SET chat='CHAT' WHERE number=2",
        ),
        (
            "UPDATE turns SET state='running' WHERE number=1",
            "UPDATE turns SET state='completed' WHERE number=1",
        ),
    ] {
        let (f, away) = (Fixture::new()?, Uuid::new_v4());
        let id = f.picture(f.chat, 101)?;
        f.set(1, &shot(&[id]));
        let with = |sql: &str| {
            let sql = sql.replace("CHAT", &f.chat.to_string());
            let sql = sql.replace("AWAY", &away.to_string());
            f.sql(&sql.replace("ID", &id.to_string()));
        };
        with(stays);
        let before = f.told(1);
        let refused = f.new_one(1).map(drop);
        assert!(refused.is_err() && f.left() == [id], "{stays}");
        assert_eq!(f.told(1), before);
        with(goes);
        let new = f.new_one(1).expect(goes);
        assert_eq!(f.left(), [new], "{goes}");
        assert_eq!(f.steps(1)[0].withheld.as_deref(), Some(ONE));
    }
    Ok(())
}

#[test]
fn nothing_goes_where_that_would_not_be_enough() -> io::Result<()> {
    let f = Fixture::new()?;
    let mine = f.picture(f.chat, 101)?;
    let id = f.picture(f.chat, 102)?;
    f.set(1, &shot(&[id]));
    // Files of the user's take the room, with and without one that is called like a tool's.
    for over in [2, 3] {
        assert!(f.new_one(over).is_err());
        assert_eq!(
            (f.left(), f.steps(1)[0].returned.len()),
            (vec![mine, id], 1)
        );
    }
    // Nor for one that the disk has no room for.
    attachments::DISK.set(Some(attachments::SPARE + LEFT_FREE));
    let refused = f.new_one(1).unwrap_err().to_string();
    assert!(refused.contains("nearly full"), "{refused}");
    assert_eq!(
        (f.left(), f.steps(1)[0].returned.len()),
        (vec![mine, id], 1)
    );
    Ok(())
}

#[test]
fn where_much_has_to_go_others_can_write_in_between() -> io::Result<()> {
    let f = Fixture::new()?;
    let ids: Vec<_> = (0..COUNT + 4).map(|_| Uuid::new_v4()).collect();
    f.set(1, &shot(&ids));
    let stored = |ids: &[Uuid], size: u64| {
        let sql = "INSERT INTO chat_attachments(id,chat,name,size,received,ready,updated)
            SELECT value,?,'Tool image.png',?3,?3,1,101 FROM json_each(?2)";
        let ids = serde_json::to_string(ids).unwrap();
        let place = params![f.chat.to_string(), ids, size];
        f.chats.db.execute(sql, place).unwrap();
    };
    let left = || -> usize {
        let sql = "SELECT count(*) FROM chat_attachments";
        f.chats.db.query_row(sql, [], |r| r.get(0)).unwrap()
    };
    let make = |first| {
        let tx = f.chats.db.unchecked_transaction().unwrap();
        let done = make(&tx, 1, 1, first);
        tx.commit().unwrap();
        done
    };
    let (large, small) = ids.split_at(3);
    stored(large, BYTES - 1);
    // Not even a part goes where all of them would not be enough.
    let mine = Uuid::new_v4();
    stored(&[mine], 1);
    assert!(make(true).is_err());
    assert_eq!((left(), f.steps(1)[0].returned.len()), (4, ids.len()));
    f.sql(&format!("DELETE FROM chat_attachments WHERE id='{mine}'"));
    // In parts by what they take, and by how many there are.
    assert!(!make(true)?);
    assert_eq!(left(), 1);
    assert!(make(false)?);
    stored(small, 1);
    assert!(!make(true)?);
    assert_eq!(left(), 1);
    // The new one is kept once all have gone.
    f.sql("DELETE FROM chat_attachments");
    f.set(1, &shot(&ids));
    stored(small, 1);
    f.within(f.picture.len() as u64)?;
    assert_eq!(left(), 1);
    assert!(f.steps(1)[0].returned == *large);
    Ok(())
}

#[test]
fn a_chat_that_goes_between_two_parts_gets_no_picture() -> io::Result<()> {
    let f = Fixture::new()?;
    let ids = [f.picture(f.chat, 101)?, f.picture(f.chat, 102)?];
    f.set(1, &shot(&ids));
    f.sql(&format!("UPDATE chat_attachments SET size={BYTES}"));
    // The first part ends with the turn that the new picture is for.
    f.sql("CREATE TRIGGER gone AFTER DELETE ON chat_attachments BEGIN DELETE FROM turns WHERE number=3; END");
    assert!(f.within(f.picture.len() as u64).is_err());
    assert_eq!(f.left(), ids[1..]);
    Ok(())
}

#[test]
fn an_error_half_way_changes_nothing() -> io::Result<()> {
    let f = Fixture::new()?;
    let ids = [f.picture(f.chat, 101)?, f.picture(f.chat, 102)?];
    f.set(1, &shot(&ids));
    let before = f.told(1);
    f.sql(
        "CREATE TRIGGER broken BEFORE DELETE ON chat_attachments
         WHEN (SELECT count(*) FROM chat_attachments)=1 BEGIN SELECT RAISE(ABORT,'broken'); END",
    );
    let error = f.new_one(2).unwrap_err().to_string();
    assert!(error.contains("broken"), "{error}");
    assert_eq!((f.left(), f.told(1)), (ids.to_vec(), before));
    Ok(())
}

#[test]
fn an_upload_that_was_given_up_goes_before_any_picture() -> io::Result<()> {
    let f = Fixture::new()?;
    let id = f.picture(f.chat, 101)?;
    f.set(1, &shot(&[id]));
    f.sql(&format!(
        "INSERT INTO chat_attachments(id,chat,name,size,updated) VALUES('x','{}','a',{},1)",
        f.chat,
        f.picture.len()
    ));
    let new = f.new_one(1)?;
    assert_eq!(f.left(), [id, new]);
    Ok(())
}

#[test]
fn a_picture_is_found_in_whichever_earlier_turn_shows_it() -> io::Result<()> {
    let f = Fixture::new()?;
    f.turn(4, f.chat, 300);
    // No step names the first one, as Ruca ended before it was written.
    let unnamed = f.picture(f.chat, 100)?;
    let (second, first) = (f.picture(f.chat, 201)?, f.picture(f.chat, 101)?);
    f.set(1, &shot(&[first]));
    f.set(2, &shot(&[second]));
    let new = f.new_one(2)?;
    assert_eq!(f.left(), [unnamed, new]);
    for turn in [1, 2] {
        assert_eq!(f.steps(turn)[0].withheld.as_deref(), Some(ONE));
    }
    Ok(())
}

#[test]
fn two_that_make_room_at_once_delete_no_more_than_both_need() -> io::Result<()> {
    let f = Fixture::new()?;
    let ids = (101..121).map(|at| f.picture(f.chat, at));
    let ids = ids.collect::<io::Result<Vec<_>>>()?;
    f.set(1, &shot(&ids));
    let limit = attachments::stored(&f.chats.db)?;
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                attachments::DISK.set(Some(u64::MAX));
                let store = crate::Store::at(&f.root.path().join("profile")).unwrap();
                let chats = store.chats().unwrap();
                for _ in 0..5 {
                    let tries = std::iter::repeat_with(|| {
                        super::super::store(&chats.db, f.runs, &tests::png(), TOOL, Some(limit))
                    });
                    // A busy computer can keep one waiting for longer than SQLite does.
                    tries.take(20).find_map(Result::ok).unwrap();
                }
            });
        }
    });
    assert_eq!(f.left().len(), 20);
    assert_eq!(f.left()[..10], ids[10..]);
    assert_eq!(f.steps(1)[0].returned, ids[10..]);
    Ok(())
}
