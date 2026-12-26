use super::*;
use crate::{Store, chat::Provider};
use serde_json::json;

struct Fixture {
    _root: tempfile::TempDir,
    chats: Chats,
    id: Uuid,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let id = chats.create(root.path(), Provider::Claude)?;
        let _root = root;
        Ok(Self { _root, chats, id })
    }

    fn add(&self, prompt: &str, answer: &str, steps: serde_json::Value) -> u64 {
        let sql = "INSERT INTO turns(chat,session,prompt,answer,state,created,steps)
            VALUES(?,?,?,?,'completed',7,?)";
        let session = Uuid::new_v4().to_string();
        let row = params![
            self.id.to_string(),
            session,
            prompt,
            answer,
            steps.to_string()
        ];
        self.chats.db.execute(sql, row).unwrap();
        self.chats.db.last_insert_rowid() as u64
    }
}

#[test]
fn each_message_has_its_time_and_what_the_agent_wrote_next() -> io::Result<()> {
    let f = Fixture::new()?;
    let first = "그래요";
    let steer = |text: &str, images: &[Uuid], after: usize| {
        json!({"action":"Read your message","target":text,"started_ms":9,
            "steer":{"images":images,"after":after}})
    };
    let steps = json!([
        {"action":"Ran","target":"ls"},
        steer("Wait", &[], first.len()),
        steer("", &[Uuid::new_v4()], first.len()),
    ]);
    let turn = f.add("Go", &format!("{first}\n\nDone"), steps);
    let said = f.chats.said(f.id, Reach::default())?.said;
    let said: Vec<_> = said
        .iter()
        .map(|s| (s.turn, s.part, s.at_ms, &*s.text, s.pictures, &*s.reply))
        .collect();
    assert_eq!(
        said,
        [
            (turn, 0, 7, "Go", false, first),
            (turn, 1, 9, "Wait", false, ""),
            (turn, 2, 9, "", true, "Done"),
        ]
    );
    Ok(())
}

#[test]
fn a_later_look_reads_only_the_end_unless_older_turns_are_gone() -> io::Result<()> {
    let f = Fixture::new()?;
    let turns: Vec<_> = (0..30)
        .map(|n| f.add(&format!("{n}"), "", json!([])))
        .collect();
    let all = f.chats.said(f.id, Reach::default())?;
    assert_eq!((all.from, all.said.len()), (0, 30));
    let next = f.add("next", "", json!([]));
    let read = f.chats.said(f.id, all.reach)?;
    assert_eq!((read.from, read.said.len()), (turns[29], 2));
    assert_eq!(f.chats.said(f.id, read.reach)?.said[0].turn, next);

    // A rewind takes the last ones back.
    let sql = "DELETE FROM turns WHERE number>?";
    f.chats.db.execute(sql, [turns[28]]).unwrap();
    let read = f.chats.said(f.id, read.reach)?;
    assert_eq!((read.from, read.said.len()), (0, 29));
    let mut plan = f
        .chats
        .db
        .prepare(&format!("EXPLAIN QUERY PLAN {SINCE}"))
        .unwrap();
    let plan: Vec<String> = plan
        .query_map(params![f.id.to_string(), 0], |r| r.get(3))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        plan,
        ["SEARCH turns USING INDEX chat_turns (chat=? AND number>?)"]
    );
    Ok(())
}
