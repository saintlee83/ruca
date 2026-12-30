use super::*;
use crate::{
    Store,
    chat::{
        Provider,
        bots::Role,
        items::{Assignee, Change, LinkKind, Status},
        runs::Plan,
        schedule::look_around::Every,
    },
};
use rusqlite::types::Value;
use std::{collections::BTreeSet, fs, path::Path};

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
    bot: Uuid,
    other: Uuid,
}

fn role(name: &str) -> Role {
    Role {
        name: name.into(),
        purpose: "Test".into(),
        watches: None,
        does: None,
        reports: None,
    }
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("notes"), "mine")?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let add = |name| chats.register_bot(root.path(), Provider::Claude, role(name));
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

    fn count(&self, sql: &str) -> u64 {
        self.chats.db.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn turn(&self, chat: Uuid, state: &str) -> (u64, String) {
        let session = Uuid::new_v4().to_string();
        self.sql(
            "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,'Go','Built it',?,?)",
            params![chat.to_string(), session, state, now()],
        );
        (self.chats.db.last_insert_rowid() as u64, session)
    }

    fn work(&self, bot: Uuid, title: &str) -> io::Result<Uuid> {
        let chat = self.chats.insert_chat(self.root.path(), Provider::Claude)?;
        self.sql(
            "INSERT INTO bot_work(chat,bot,title,created) VALUES(?,?,?,1)",
            params![chat.to_string(), bot.to_string(), title],
        );
        Ok(chat)
    }

    fn change(&self, bot: Uuid, change: Change) -> io::Result<u64> {
        let made = self.chats.change_item(bot, Uuid::new_v4(), None, change)?;
        Ok(made.number)
    }

    fn item(&self, bot: Uuid, title: &str) -> io::Result<u64> {
        self.change(
            bot,
            Change::Add {
                chat: None,
                title: title.into(),
                description: String::new(),
                done_means: String::new(),
                status: Status::Planned,
            },
        )
    }

    fn give(&self, from: Uuid, item: u64, revision: u64, to: Uuid) -> io::Result<()> {
        let to = Assignee::Bot { bot_id: to };
        self.chats
            .reassign_owner_item(from, item, revision, Uuid::new_v4(), to, None)
            .map(|_| ())
    }

    fn delete(&self) -> io::Result<Vec<GoneChat>> {
        let shown = self.chats.review_bot_deletion(self.bot)?;
        self.chats.delete_bot(self.bot, &shown)
    }

    /// Every row that names one of `ids`, as table and values.
    fn naming(&self, ids: &[String]) -> Vec<(String, String)> {
        let tables = groups::ids(
            &self.chats.db,
            "SELECT name FROM sqlite_schema WHERE type=? ORDER BY name",
            "table",
        )
        .unwrap();
        let mut found = vec![];
        for table in tables {
            let mut query = self
                .chats
                .db
                .prepare(&format!("SELECT * FROM {table}"))
                .unwrap();
            let columns = query.column_count();
            let mut rows = query.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                let values: Vec<Value> = (0..columns).map(|i| row.get(i).unwrap()).collect();
                let text = format!("{values:?}");
                if ids.iter().any(|id| text.contains(id)) {
                    found.push((table.clone(), text));
                }
            }
        }
        found
    }
}

/// The tables whose rows stay with the bot's ID in them, and why.
const STAYS: &[&str] = &[
    // The posts and answers of a group the bot was in.
    "bot_group_chats",
    "bot_group_deliveries",
    // An item that was on another bot's board too, and its log there.
    "bot_items",
    "bot_item_events",
    // Refused while there are any.
    "run_tasks",
    "run_worker_lifecycle",
    // A paired client's receipt, which must not make the bot again.
    "paired_bot_creations",
    "retired_bots",
];

#[test]
fn a_new_table_about_bots_is_deleted_from_or_listed_as_staying() {
    fn sources(dir: &Path, text: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, text);
            } else if path.extension().is_some_and(|kind| kind == "rs")
                && !path.ends_with("tests.rs")
                && !path.ends_with("bots/delete.rs")
            {
                text.push(fs::read_to_string(path).unwrap());
            }
        }
    }
    let mut files = vec![];
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let mut found = BTreeSet::new();
    for text in &files {
        for made in text.split("CREATE TABLE ").skip(1) {
            let made = made.strip_prefix("IF NOT EXISTS ").unwrap_or(made);
            let (table, rest) = made.split_once('(').unwrap();
            let columns = rest.split(';').next().unwrap();
            let named = |column: &str| {
                columns
                    .split([',', '\n', '"'])
                    .any(|part| part.trim_start().starts_with(&format!("{column} TEXT")))
            };
            for column in ["bot", "sender", "target"] {
                if named(column) {
                    found.insert((table.trim(), column));
                }
            }
        }
    }
    assert!(found.len() > 35, "{found:?}");
    for (table, column) in found {
        assert!(
            STAYS.contains(&table) || GOES.iter().any(|goes| (goes.0, goes.1) == (table, column)),
            "delete.rs does not say what happens to {table}.{column}"
        );
    }
}

#[test]
fn a_bot_goes_with_all_it_holds_and_leaves_its_chats_and_the_other_bot_alone() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, bot, other) = (&f.chats, f.bot, f.other);
    let home = chats.open_bot_thread(bot, "home")?;
    let review = chats.open_bot_thread(bot, "Review")?;
    f.sql(
        "INSERT INTO chat_by_hand(id,chat) VALUES('mine',?)",
        [review.to_string()],
    );
    let blank = chats.start_bot_session(bot, Uuid::new_v4())?.session_id;
    let run = f.work(bot, "Nightly")?;
    let never = f.work(bot, "Never ran")?;
    let (_, limited) = f.turn(home, "failed");
    f.turn(review, "completed");
    f.turn(run, "completed");
    let named = chats.chat_title(review)?;
    assert!(!named.editable);
    let id = attachments::store(&chats.db, home, "a.pdf", b"a")?;
    let file = chats.lay_file(home, id)?;
    let line = crate::chat::files::notes(std::slice::from_ref(&file));
    chats.queue_add(home, format!("Later{line}"))?;
    chats.db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_usage_limits(session TEXT PRIMARY KEY, resets INTEGER, auto INTEGER NOT NULL DEFAULT 0)",
    ).map_err(db_err)?;
    f.sql("INSERT INTO chat_usage_limits VALUES(?,1,1)", [&limited]);
    f.sql(
        "INSERT INTO chat_prompt_cache(chat,requested) VALUES(?,1)",
        [home.to_string()],
    );
    for id in [bot, other] {
        let item = f.item(id, "Tidy up")?;
        f.change(
            id,
            Change::Link {
                number: item,
                kind: LinkKind::Url,
                reference: "https://example.com".into(),
            },
        )?;
        chats.edit_memory(id, None, Some("Likes tests"), None)?;
        chats.save_prompt(id, "check", "Check it")?;
        chats.schedule(id, "check", 3600, false, true)?;
        chats.set_look_around(id, Some(Every::Morning))?;
        chats.set_look_focus(id, "Tests")?;
        chats.suggest_board_items(id)?;
        chats.create_gate(id, Uuid::new_v4(), None, "Go?", &["check".into()], None)?;
        chats.owner_board(id, &[], false, None, 1)?;
        chats.board_opened(id, 2)?;
        chats.pause_bot(id, true)?;
    }
    let trigger = chats.register_event_trigger(bot, "check", "webhook.call", None, true)?;
    let key = chats.store.generate_webhook_key()?["keyId"]
        .as_str()
        .unwrap()
        .to_owned();
    chats.register_webhook(trigger, key.parse().unwrap())?;
    chats.allow_handoff(bot, other)?;
    let team: Uuid = chats
        .create_group("Team", &[bot, other])?
        .id
        .parse()
        .unwrap();
    let folder = chats.bot(bot)?.cwd.canonicalize()?;

    let shown = chats.review_bot_deletion(bot)?;
    assert_eq!(
        (shown.chats, shown.queued, shown.items, shown.memories),
        (3, 1, 1, 1)
    );
    assert_eq!(shown.silent, 2);
    // The hourly one, the look around and the webhook.
    assert_eq!((shown.automations, shown.groups), (3, 1));
    let schedules = chats.schedules(Some(bot))?;
    let held: BTreeSet<_> = f
        .naming(&[bot.to_string()])
        .into_iter()
        .map(|row| row.0)
        .collect();
    assert!(held.len() > 18, "{held:?}");
    let its = |rows: Vec<(String, String)>| -> Vec<_> {
        let of = bot.to_string();
        let rows = rows.into_iter().filter(|(_, row)| !row.contains(&of));
        rows.collect()
    };
    let before = its(f.naming(&[other.to_string()]));
    assert!(before.len() > 12, "{before:?}");

    let gone = chats.delete_bot(bot, &shown)?;
    for (_, cwd, _) in &gone {
        // As it was given, which can be a short name on Windows.
        assert_eq!(cwd.canonicalize()?, folder);
    }
    let gone: BTreeSet<_> = gone.into_iter().map(|(chat, ..)| chat).collect();
    assert_eq!(gone, BTreeSet::from([blank, never]));
    assert_eq!(chats.bot(bot).unwrap_err().kind(), io::ErrorKind::NotFound);
    assert!(chats.bots()?.iter().all(|row| row.id == other));
    let mut ids = vec![bot.to_string(), trigger.to_string()];
    ids.extend(schedules.iter().map(|schedule| schedule.id.to_string()));
    ids.extend(gone.iter().map(Uuid::to_string));
    let left = f.naming(&ids);
    assert!(
        left.iter().all(|(table, _)| table == "retired_bots"),
        "{left:?}"
    );
    assert_eq!(its(f.naming(&[other.to_string()])), before);

    assert_eq!(f.count("SELECT count(*) FROM chat_by_hand"), 0);

    // Its chats are the owner's now, under the names they had, and nothing goes on by itself.
    for (chat, title) in [
        (home, "Planner · Home Chat"),
        (review, "Review"),
        (run, "Nightly"),
    ] {
        let now = chats.chat_title(chat)?;
        assert_eq!((now.title.as_deref(), now.editable), (Some(title), true));
        assert_eq!(chats.history(chat, None, 9)?.len(), 1);
        assert!(chats.independent_chat(chat)?);
    }
    assert!(chats.queue_list(home)?.is_empty());
    assert!(chats.attachments(home)?.is_empty() && !Path::new(&file.path).exists());
    assert_eq!(f.count("SELECT auto FROM chat_usage_limits"), 3);
    assert_eq!(
        f.count("SELECT count(*) FROM chat_prompt_cache WHERE requested IS NOT NULL"),
        0
    );
    let team = chats.group(team)?;
    assert_eq!((team.members, team.revision), (vec![other.to_string()], 2));
    assert_eq!(fs::read_to_string(folder.join("notes"))?, "mine");
    // A client that still knows the bot cannot bring any of it back.
    assert!(
        chats
            .db
            .execute(
                "INSERT INTO bot_threads(bot,name,chat,created) VALUES(?,'x','x',1)",
                [bot.to_string()]
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn work_under_way_or_in_other_hands_keeps_the_bot() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, bot, other) = (&f.chats, f.bot, f.other);
    let why = || f.delete().unwrap_err().to_string();
    let home = chats.open_bot_thread(bot, "home")?;
    // No worker yet: a turn just made counts as running until its worker had time to start.
    let (turn, _) = f.turn(home, "queued");
    assert!(why().contains("is working"), "{}", why());
    let end = |turn| f.sql("UPDATE turns SET state='completed' WHERE number=?", [turn]);
    end(turn);

    let run = f.work(bot, "Nightly")?;
    f.sql(
        "INSERT INTO schedule_run_options(chat,schedule,state) VALUES(?,'s','waiting')",
        [run.to_string()],
    );
    assert!(why().contains("being checked"), "{}", why());
    f.sql(
        "UPDATE schedule_run_options SET state='skipped_precheck'",
        [],
    );
    f.sql(
        "INSERT INTO schedule_run_setups(chat,schedule,project,script,state,since) VALUES(?,'s',x'','','running',?)",
        params![run.to_string(), now()],
    );
    assert!(why().contains("setup script"), "{}", why());
    // Its worker is gone and said nothing, so the bot does not wait for it.
    f.sql("UPDATE schedule_run_setups SET since=1", []);

    let child = f.work(other, "Handed over")?;
    let (turn, _) = f.turn(child, "running");
    f.sql(
        "INSERT INTO bot_handoffs VALUES('h',?,?,'g',?,?,?,'Check')",
        params![
            bot.to_string(),
            other.to_string(),
            home.to_string(),
            child.to_string(),
            turn
        ],
    );
    assert!(why().contains("Another bot is working"), "{}", why());
    end(turn);

    let alone: Uuid = chats.create_group("Solo", &[bot])?.id.parse().unwrap();
    assert!(why().contains("“Solo”"), "{}", why());
    chats.update_group(alone, 1, None, &[bot, other])?;

    let queued = chats.queue_add(home, "Later".into())?;
    chats.db.execute_batch("CREATE TABLE IF NOT EXISTS chat_edit_holds(item TEXT PRIMARY KEY,chat TEXT NOT NULL,revision INTEGER NOT NULL,editor BLOB NOT NULL,expires INTEGER NOT NULL)").map_err(db_err)?;
    f.sql(
        "INSERT INTO chat_edit_holds VALUES(?,?,1,x'00',?)",
        params![queued.id.to_string(), home.to_string(), now() + 60_000],
    );
    assert!(why().contains("being edited"), "{}", why());
    f.sql("DELETE FROM chat_edit_holds", []);

    let runs = chats.runs(f.root.path())?;
    let id = Uuid::new_v4();
    runs.create(id, "Ship the release")?;
    chats.save_prompt(bot, "check", "Check it")?;
    runs.add_task(
        id,
        Plan {
            id: Uuid::new_v4(),
            bot,
            saved: "check".into(),
            parent: None,
            requires: vec![],
        },
    )?;
    assert!(why().contains("“Ship the release”"), "{}", why());
    f.sql("DELETE FROM run_tasks", []);
    // Nothing went in all these tries.
    assert_eq!(chats.queue_list(home)?.len(), 1);
    assert_eq!(chats.history(home, None, 9)?.len(), 1);
    f.delete()?;
    assert_eq!(chats.history(child, None, 9)?.len(), 1);
    Ok(())
}

#[test]
fn a_change_after_the_question_deletes_nothing() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, bot) = (&f.chats, f.bot);
    let home = chats.open_bot_thread(bot, "home")?;
    let item = f.item(bot, "First")?;
    let (spare, unused) = (f.work(bot, "Spare")?, f.work(bot, "Unused")?);
    f.turn(spare, "completed");
    let queued = chats.queue_add(home, "Now".into())?;
    chats.edit_memory(bot, None, Some("Old fact"), None)?;
    let folder = chats.bot_skills_folder(bot);
    fs::create_dir_all(folder.join("one"))?;
    fs::write(folder.join("one/SKILL.md"), "")?;
    let changes: [&dyn Fn() -> io::Result<()>; 12] = [
        // As many as before, but not the same ones.
        &|| {
            f.item(bot, "Second")?;
            f.give(bot, item, 1, f.other)
        },
        &|| {
            f.sql(
                "UPDATE turns SET chat=? WHERE chat=?",
                [unused.to_string(), spare.to_string()],
            );
            Ok(())
        },
        &|| {
            chats.queue_delete(home, queued.id, queued.revision)?;
            chats.queue_add(home, "Then".into()).map(|_| ())
        },
        &|| {
            chats
                .edit_memory(bot, Some("Old fact"), Some("Changed fact"), None)
                .map(|_| ())
        },
        &|| fs::rename(folder.join("one"), folder.join("two")),
        &|| {
            f.sql(
                "UPDATE bot_schedules SET prompt='Something else' WHERE bot=?",
                [bot.to_string()],
            );
            Ok(())
        },
        // More than before.
        &|| f.item(bot, "New").map(|_| ()),
        &|| {
            chats
                .edit_memory(bot, None, Some("New fact"), None)
                .map(|_| ())
        },
        &|| {
            f.turn(home, "completed");
            Ok(())
        },
        &|| chats.queue_add(home, "Later".into()).map(|_| ()),
        &|| {
            chats.save_prompt(bot, "check", "Check it")?;
            chats.schedule(bot, "check", 3600, false, true).map(|_| ())
        },
        &|| chats.rename_bot(bot, "Another name"),
    ];
    chats.save_prompt(bot, "daily", "Look")?;
    chats.schedule(bot, "daily", 3600, false, true)?;
    // When it runs next is no news.
    let shown = chats.review_bot_deletion(bot)?;
    f.sql(
        "UPDATE bot_schedules SET next_ms=next_ms+1 WHERE bot=?",
        [bot.to_string()],
    );
    assert_eq!(chats.review_bot_deletion(bot)?, shown);
    for change in changes {
        let shown = chats.review_bot_deletion(bot)?;
        change()?;
        let error = chats.delete_bot(bot, &shown).unwrap_err().to_string();
        assert!(error.contains("was not deleted"), "{error}");
        chats.bot(bot)?;
    }
    f.delete().map(|_| ())
}

#[test]
fn items_that_moved_leave_the_other_board_as_it_was_and_their_numbers_taken() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, bot, other) = (&f.chats, f.bot, f.other);
    let given = f.item(bot, "Given away")?;
    let own = f.item(bot, "Own")?;
    let taken = f.item(other, "Taken over")?;
    f.give(bot, given, 1, other)?;
    f.give(other, taken, 1, bot)?;
    let board = |bot| chats.owner_board(bot, &[], false, None, 10);
    let (before, detail) = (board(other)?, chats.owner_item(other, given, None, 10)?);
    assert_eq!(chats.review_bot_deletion(bot)?.items, 2);
    f.delete()?;
    assert_eq!(board(other)?, before);
    assert_eq!(chats.owner_item(other, given, None, 10)?, detail);
    let left = |item: u64| {
        f.count(&format!(
            "SELECT count(*) FROM bot_items WHERE number={item}"
        ))
    };
    assert_eq!((left(given), left(own), left(taken)), (1, 0, 1));
    // The highest number was the taken item's: a new one goes on after it.
    let next = f.item(other, "Next")?;
    assert!(next > taken);
    chats.owner_item(other, next, None, 10)?;
    Ok(())
}

#[test]
fn a_chat_that_goes_with_its_bot_is_told_with_its_account() -> io::Result<()> {
    let f = Fixture::new()?;
    let chat = f.chats.open_bot_thread(f.bot, "Blank")?;
    f.chats.add_account(Provider::Claude, "work", None)?;
    f.sql(
        "INSERT INTO chat_provider_accounts(chat,account) SELECT ?,id FROM provider_accounts",
        [chat.to_string()],
    );
    let gone = f.delete()?;
    let told = gone
        .iter()
        .map(|(id, _, account)| (*id, account.as_deref()));
    assert_eq!(told.collect::<Vec<_>>(), [(chat, Some("work"))]);
    Ok(())
}

#[test]
fn empty_chats_bind_new_replaced_and_incomplete_attachments_to_the_confirmation() -> io::Result<()>
{
    let f = Fixture::new()?;
    let chats = &f.chats;
    let silent = chats.open_bot_thread(f.bot, "Unsent")?;
    let kept = chats.open_bot_thread(f.bot, "History")?;
    f.turn(kept, "completed");
    let old = attachments::store(&chats.db, kept, "historic.csv", b"past")?;
    let review = || chats.review_bot_deletion(f.bot);
    let before = review()?;
    assert!(before.saved_copies.is_empty());

    let id = chats.attachment_start(silent, "draft.tsv", 4, None)?.id;
    assert!(chats.delete_bot(f.bot, &before).is_err());
    let started = review()?;
    assert_eq!(
        started.saved_copies,
        [format!("draft.tsv · 0 of 4 bytes uploaded · {id}")]
    );
    chats.attachment_append(silent, id, 0, b"data")?;
    assert!(chats.delete_bot(f.bot, &started).is_err());
    let full = review()?;
    chats.attachment_commit_from_peer(silent, id, None)?;
    assert!(chats.delete_bot(f.bot, &full).is_err());
    let saved = review()?;
    assert_eq!(saved.saved_copies, [format!("draft.tsv · 4 bytes · {id}")]);
    f.sql(
        "UPDATE chat_attachments SET updated=updated+1 WHERE id=?",
        [id.to_string()],
    );
    assert!(chats.delete_bot(f.bot, &saved).is_err());
    assert_eq!(chats.verified_attachment(silent, id, 4)?.1, b"data");

    let current = review()?;
    chats.remove_attachment(silent, id, false)?;
    let other = chats.attachment_start(silent, "draft.tsv", 4, None)?.id;
    chats.attachment_append(silent, other, 0, b"same")?;
    chats.attachment_commit_from_peer(silent, other, None)?;
    assert_eq!(f.count("SELECT count(*) FROM paired_file_uploads"), 1);
    assert!(chats.delete_bot(f.bot, &current).is_err());
    assert_eq!(chats.verified_attachment(silent, other, 4)?.1, b"same");
    let final_review = review()?;
    assert_eq!(
        final_review.saved_copies,
        [format!("draft.tsv · 4 bytes · {other}")]
    );
    chats.delete_bot(f.bot, &final_review)?;
    assert!(chats.info(silent).is_err());
    assert_eq!(chats.verified_attachment(kept, old, 4)?.1, b"past");
    assert_eq!(f.count("SELECT count(*) FROM paired_file_uploads"), 0);
    Ok(())
}

#[test]
fn deleting_a_bot_removes_its_project_links_and_task_list_without_touching_another_bot()
-> io::Result<()> {
    let f = Fixture::new()?;
    for bot in [f.bot, f.other] {
        f.chats.set_look_around(bot, Some(Every::WhenAsked))?;
        f.sql(
            "INSERT INTO bot_skill_projects(bot,project,provider) VALUES(?,?,?)",
            params![
                bot.to_string(),
                serde_json::to_vec(f.root.path().as_os_str())?,
                Provider::Claude.name()
            ],
        );
        f.sql(
            "INSERT INTO bot_look_sources(schedule,app,revision)
               SELECT schedule,'Linear','sample' FROM bot_look_arounds WHERE bot=?",
            [bot.to_string()],
        );
    }
    assert_eq!(f.count("SELECT count(*) FROM bot_skill_projects"), 2);
    assert_eq!(f.count("SELECT count(*) FROM bot_look_sources"), 2);
    f.delete()?;
    for (table, query) in [
        ("skills", "SELECT bot FROM bot_skill_projects"),
        (
            "tasks",
            "SELECT b.bot FROM bot_look_sources s JOIN bot_look_arounds b ON s.schedule=b.schedule",
        ),
    ] {
        let owners = f
            .chats
            .db
            .prepare(query)
            .and_then(|mut q| {
                q.query_map([], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(db_err)?;
        assert_eq!(owners, [f.other.to_string()], "{table}");
    }
    assert_eq!(f.count("SELECT count(*) FROM bot_look_sources"), 1);
    Ok(())
}

#[test]
fn tools_and_same_named_skill_files_are_rechecked_and_a_failed_commit_restores_them()
-> io::Result<()> {
    use crate::chat::bots::own_tools::{Server, Tool};
    let f = Fixture::new()?;
    let (chats, bot) = (&f.chats, f.bot);
    let before = chats.review_bot_deletion(bot)?;
    let tool = Tool {
        name: "reader".into(),
        server: Server::Command {
            command: "read-guide".into(),
            args: vec![],
            env: vec![],
        },
    };
    chats.save_bot_tool(bot, None, &tool)?;
    assert!(chats.delete_bot(bot, &before).is_err());
    let folder = chats.bot_skills_folder(bot).join("one");
    fs::create_dir_all(&folder)?;
    let file = folder.join("SKILL.md");
    fs::write(&file, "One")?;
    let consent = chats.review_bot_deletion(bot)?;
    assert!(
        consent
            .tool_and_skill_names
            .contains(&"Tool · reader".into())
    );
    fs::write(&file, "Two")?;
    assert!(chats.delete_bot(bot, &consent).is_err());
    let changed = chats.review_bot_deletion(bot)?;
    let failure = chats.commit_without_skills(bot, changed.managed.as_ref(), || {
        assert!(!file.exists());
        Err(io::Error::other("mock commit failure"))
    });
    assert!(failure.is_err());
    assert_eq!(fs::read_to_string(&file)?, "Two");
    let mut next = tool.clone();
    if let Server::Command { args, .. } = &mut next.server {
        args.push("other".into());
    }
    chats.save_bot_tool(bot, Some(&tool), &next)?;
    assert!(chats.delete_bot(bot, &changed).is_err());
    assert!(file.is_file());
    f.delete()?;
    assert!(!file.exists());
    Ok(())
}
