use super::*;
use crate::Store;

/// An hour more, so that a clock change never leaves two of them in one night.
const DAY: u64 = 25 * 60 * 60 * 1000;

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
    bot: Uuid,
    /// The start of a night the tidy-up was already on for.
    night: u64,
}

impl Fixture {
    fn new(texts: &[&str]) -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let role = bots::Role {
            name: "Planner".into(),
            purpose: "Test".into(),
            watches: None,
            does: None,
            reports: None,
        };
        let bot = chats.register_bot(root.path(), Provider::Claude, role)?;
        for text in texts {
            chats.edit_memory(bot, None, Some(text), None)?;
        }
        let night = Calendar::parse(NIGHT, None)?.latest(now())?;
        let f = Self {
            root,
            chats,
            bot,
            night,
        };
        f.chats.set_tidy_up(bot, true)?;
        f.sql(&format!("UPDATE bot_tidy_ups SET on_since={}", night - 1));
        Ok(f)
    }

    fn sql(&self, sql: &str) {
        self.chats.db.execute_batch(sql).unwrap();
    }

    fn texts(&self) -> Vec<String> {
        let facts = self.chats.memory_facts(self.bot, None, 100).unwrap();
        let mut texts: Vec<_> = facts.into_iter().map(|fact| fact.text).collect();
        texts.sort();
        texts
    }

    fn claim(&self, at: u64) -> Option<Night> {
        self.chats.claim_tidy_up(at).unwrap()
    }

    fn seen(&self) -> (Snapshot, impl Fn(&str) -> String + use<>) {
        let seen = self.chats.tidy_snapshot(self.bot).unwrap();
        let ids: Vec<_> = seen
            .facts
            .iter()
            .map(|fact| (fact.text.clone(), fact.id.clone()))
            .collect();
        let id = move |text: &str| ids.iter().find(|(said, _)| said == text).unwrap().1.clone();
        (seen, id)
    }

    fn view(&self) -> TidyUp {
        self.chats.tidy_up(self.bot).unwrap()
    }
}

const FACTS: [&str; 8] = [
    "Friday is ship day",
    "Lunch at noon",
    "Old office",
    "Ship on Fridays",
    "Tabs",
    "Uses Rust",
    "Writes tests",
    "Yearly review",
];

/// A merge, a reword and a drop.
fn changes(id: impl Fn(&str) -> String) -> Vec<Change> {
    vec![
        Change::Merge {
            facts: vec![id("Friday is ship day"), id("Ship on Fridays")],
            text: "Ship every Friday".into(),
        },
        Change::Reword {
            fact: id("Tabs"),
            text: "Indent with tabs".into(),
        },
        Change::Drop {
            fact: id("Old office"),
        },
    ]
}

#[test]
fn a_question_left_open_does_not_hold_the_night_back() -> io::Result<()> {
    let f = Fixture::new(&["One"])?;
    let home = f.chats.open_bot_thread(f.bot, "home")?;
    let mine = Uuid::new_v4();
    f.sql(&format!(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES('{home}','{mine}','Hi','running',{})",
        now()
    ));
    assert_eq!(f.claim(f.night + 1), None);
    f.sql(&format!(
        "INSERT INTO chat_asks(item,chat,session,created,label,state) VALUES('i','{home}','{mine}',1,'Bash','pending')"
    ));
    assert!(f.claim(f.night + 1).is_some());
    Ok(())
}

#[test]
fn a_night_is_claimed_once_and_only_when_it_is_owed() -> io::Result<()> {
    let f = Fixture::new(&["One"])?;
    let (chats, bot, night) = (&f.chats, f.bot, f.night);
    // Off, as it is for every bot until its owner turns it on.
    f.sql("DELETE FROM bot_tidy_ups");
    assert!(!f.view().on);
    assert_eq!(f.claim(night + 1), None);
    // Turned on after 3 AM, it waits for the next night.
    chats.set_tidy_up(bot, true)?;
    assert!(f.view().on);
    assert_eq!(f.claim(now()), None);
    f.sql(&format!("UPDATE bot_tidy_ups SET on_since={}", night - 1));
    chats.pause_bot(bot, true)?;
    assert_eq!(f.claim(night + 1), None);
    chats.pause_bot(bot, false)?;
    chats.scheduler_pause(Some(true))?;
    assert_eq!(f.claim(night + 1), None);
    chats.scheduler_pause(Some(false))?;

    // A chat that works holds it back, but the night stays owed.
    let home = chats.open_bot_thread(bot, "home")?;
    let turn = Uuid::new_v4();
    f.sql(&format!(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES('{home}','{turn}','Hi','running',{})",
        now()
    ));
    assert_eq!(f.claim(night + 1), None);
    f.sql("UPDATE turns SET state='completed'");

    // Ruca was closed at 3 AM. Two windows open at once and one gets the night.
    let late = night + DAY / 2;
    let profile = f.root.path().join("profile");
    let claims: Vec<_> = std::thread::scope(|scope| {
        let windows: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    let chats = Store::at(&profile).unwrap().chats().unwrap();
                    chats.claim_tidy_up(late).unwrap()
                })
            })
            .collect();
        windows
            .into_iter()
            .filter_map(|w| w.join().unwrap())
            .collect()
    });
    assert_eq!(claims.len(), 1);
    // It never ends, as after a crash: not again until the next night.
    assert_eq!(f.claim(late + 1), None);
    // The clock moved back during the run.
    f.sql(&format!(
        "UPDATE bot_tidy_ups SET started={}",
        now() + 2 * RUN_LIMIT_MS
    ));
    assert!(!f.view().running);
    f.sql(&format!(
        "UPDATE bot_tidy_ups SET started={}",
        now() - RUN_LIMIT_MS
    ));
    let view = f.view();
    assert!(view.on && !view.running);
    assert_eq!(view.error.as_deref(), Some(UNFINISHED));
    let next = f.claim(night + 2 * DAY).unwrap();
    assert!(
        chats
            .finish_tidy_up(&claims[0], Err("Late".into()))?
            .is_none()
    );
    let kept: Option<String> = chats
        .db
        .query_row("SELECT error FROM bot_tidy_ups", [], |r| r.get(0))
        .map_err(db_err)?;
    assert_eq!(kept, None);
    // Nothing to change ends well, and without a new fact later nights start nothing.
    assert_eq!(chats.finish_tidy_up(&next, Ok((f.seen().0, vec![])))?, None);
    assert!(f.view().last.is_none());
    assert_eq!(f.claim(night + 3 * DAY), None);
    chats.edit_memory(bot, None, Some("Two"), None)?;
    // The night without news is over.
    assert_eq!(f.claim(night + 3 * DAY), None);
    assert!(f.claim(night + 5 * DAY).is_some());
    Ok(())
}

#[test]
fn a_run_is_undone_as_a_whole_after_a_restart_and_not_made_again() -> io::Result<()> {
    let mut f = Fixture::new(&FACTS)?;
    let run = f.claim(f.night + 1).unwrap();
    let (seen, id) = f.seen();
    assert_eq!(f.chats.finish_tidy_up(&run, Ok((seen, changes(id))))?, None);
    let tidied = [
        "Indent with tabs",
        "Lunch at noon",
        "Ship every Friday",
        "Uses Rust",
        "Writes tests",
        "Yearly review",
    ];
    assert_eq!(f.texts(), tidied);
    // The history drops what is this old, but not while the undo is offered.
    f.sql("UPDATE bot_memory_history SET at=1");
    f.chats = Store::at(&f.root.path().join("profile"))?.chats()?;
    f.chats.memory_history(f.bot, None, 1)?;
    let last = f.view().last.unwrap();
    assert_eq!((last.changes.len(), last.undone), (4, false));

    assert!(f.chats.undo_tidy_up(f.bot, last.first + 1).is_err());
    assert_eq!(f.texts(), tidied);
    assert_eq!(f.chats.undo_tidy_up(f.bot, last.first)?, 0);
    assert_eq!(f.texts(), FACTS);
    assert!(f.view().last.unwrap().undone);
    assert!(f.chats.undo_tidy_up(f.bot, last.first).is_err());
    assert_eq!(f.claim(f.night + 2 * DAY), None);
    f.sql("DELETE FROM bot_memory_history");
    assert_eq!(f.claim(f.night + 3 * DAY), None);
    Ok(())
}

#[test]
fn the_undo_leaves_what_was_changed_since() -> io::Result<()> {
    let f = Fixture::new(&FACTS)?;
    let (chats, bot) = (&f.chats, f.bot);
    let run = f.claim(f.night + 1).unwrap();
    let (seen, id) = f.seen();
    chats.finish_tidy_up(&run, Ok((seen, changes(id))))?;
    let first = f.view().last.unwrap().first;
    // The owner rewords one result and saves the words of a dropped fact again.
    chats.edit_memory(bot, Some("Indent with tabs"), Some("Two spaces"), None)?;
    chats.edit_memory(bot, None, Some("Old office"), None)?;
    assert_eq!(chats.undo_tidy_up(bot, first)?, 2);
    let mut kept: Vec<_> = FACTS.iter().filter(|text| **text != "Tabs").collect();
    kept.push(&"Two spaces");
    kept.sort();
    assert_eq!(f.texts().iter().collect::<Vec<_>>(), kept);
    Ok(())
}

#[test]
fn a_run_saves_nothing_over_a_change_or_once_turned_off() -> io::Result<()> {
    let f = Fixture::new(&FACTS)?;
    let (chats, bot) = (&f.chats, f.bot);
    let run = f.claim(f.night + 1).unwrap();
    let (seen, id) = f.seen();
    chats.edit_memory(bot, Some("Uses Rust"), Some("Uses Zig"), None)?;
    let before = f.texts();
    let error = chats
        .finish_tidy_up(&run, Ok((seen, changes(id))))?
        .unwrap();
    assert!(error.contains("facts changed during"), "{error}");
    assert_eq!(f.view().error, Some(error));
    assert_eq!(f.texts(), before);

    // A change that can't be saved takes the ones before it along.
    let run = f.claim(f.night + 2 * DAY).unwrap();
    let (mut seen, id) = f.seen();
    let mut asked = changes(id);
    asked.push(Change::Reword {
        fact: seen.facts[0].id.clone(),
        text: "Yearly review".into(),
    });
    // As if this fact were older than what the agent was given.
    let hidden = seen.facts.iter().position(|f| f.text == "Yearly review");
    seen.facts.remove(hidden.unwrap());
    seen.more = true;
    let error = chats.finish_tidy_up(&run, Ok((seen, asked)))?.unwrap();
    assert!(error.contains("nothing changed"), "{error}");
    assert_eq!(f.texts(), before);

    // Off, or off and on again, while the agent was at work.
    for (nights, on) in [(3, false), (4, true)] {
        f.sql(&format!("UPDATE bot_tidy_ups SET on_since={}", f.night - 1));
        let run = f.claim(f.night + nights * DAY).unwrap();
        let (seen, id) = f.seen();
        chats.set_tidy_up(bot, on)?;
        if on {
            f.sql(&format!(
                "UPDATE bot_tidy_ups SET on_since={}",
                run.started + 1
            ));
        }
        assert_eq!(chats.finish_tidy_up(&run, Ok((seen, changes(id))))?, None);
        assert_eq!(f.texts(), before);
    }
    Ok(())
}

#[test]
fn one_run_takes_out_a_quarter_of_the_facts_at_most() -> io::Result<()> {
    let f = Fixture::new(&FACTS)?;
    let run = f.claim(f.night + 1).unwrap();
    let (seen, _) = f.seen();
    let all = seen.facts.iter().map(|fact| Change::Drop {
        fact: fact.id.clone(),
    });
    let all = all.collect();
    let error = f.chats.finish_tidy_up(&run, Ok((seen, all)))?.unwrap();
    assert!(error.contains("6 changes were left out"), "{error}");
    assert_eq!(f.texts().len(), 6);
    // The rest is not tried again every night.
    assert_eq!(f.claim(f.night + 2 * DAY), None);
    Ok(())
}

#[test]
fn failed_runs_wait_for_the_next_night_and_ten_turn_it_off() -> io::Result<()> {
    let f = Fixture::new(&["One"])?;
    for nights in 0..u64::from(FAILURES) {
        assert!(f.view().on);
        let at = f.night + nights * DAY + DAY / 4;
        let run = f.claim(at).unwrap();
        let error = f.chats.finish_tidy_up(&run, Err("No answer".into()))?;
        assert_eq!(error.as_deref(), Some("No answer"));
        assert_eq!(f.claim(at + 1), None);
    }
    let view = f.view();
    assert!(!view.on && view.gave_up);
    assert_eq!(view.error.as_deref(), Some("No answer"));
    let later = f.night + 20 * DAY;
    assert_eq!(f.claim(later), None);
    f.chats.set_tidy_up(f.bot, true)?;
    let view = f.view();
    assert!(view.on && view.error.is_none());
    assert!(f.claim(later).is_some());
    Ok(())
}

#[test]
fn a_clock_that_ran_far_ahead_does_not_hold_the_nights_back() -> io::Result<()> {
    let f = Fixture::new(&["Uses tabs"])?;
    let ahead = f.night + 400 * DAY;
    assert!(f.claim(ahead).is_some());
    // The night it is corrected in may have had its tidy-up. The next has one.
    assert!(f.claim(f.night + 1).is_none());
    assert!(f.claim(f.night + DAY).is_some());
    // The same for one turned on by such a clock.
    f.sql(&format!("UPDATE bot_tidy_ups SET on_since={ahead},night=0"));
    assert!(f.claim(f.night + 2 * DAY).is_some());
    Ok(())
}
