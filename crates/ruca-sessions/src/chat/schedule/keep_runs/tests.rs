use super::*;
use crate::chat::schedule::local::{Save, Target, Timing};
use std::path::Path;

const MINUTE: u64 = 60_000;

#[test]
fn an_automation_keeps_its_last_runs_and_everything_that_is_the_users() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
    let target = Target::Workspace {
        cwd: root.path(),
        provider: Provider::Claude,
    };
    let create = Save::Create { enabled: true };
    let job = chats.save_schedule(create, target, "Audit", "Audit", Timing::Interval(60), None)?;
    let sql = |sql: &str, values: &[&dyn rusqlite::ToSql]| chats.db.execute(sql, values).unwrap();
    let start = now() / MINUTE * MINUTE - 1000 * MINUTE;
    let slot = |n: u64| start + n * MINUTE;
    let run = |n| chats.reserve_run(&job, slot(n), true).map(|run| run.0);

    // A chat with messages, a run that still waits, and two that shared a terminal.
    let talked = run(0)?;
    sql(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'Audit','completed',1)",
        &[&talked.to_string(), &Uuid::new_v4().to_string()],
    );
    let waits = run(1)?;
    sql(
        "INSERT INTO schedule_run_options(chat,schedule,state) VALUES(?,?,'deferred')",
        &[&waits.to_string(), &job.id.to_string()],
    );
    let terminals = [run(2)?, run(3)?];
    let session = Uuid::new_v4();
    for run in terminals {
        sql(
            "INSERT INTO schedule_terminal_runs(run,session,state,started,finished) VALUES(?,?,'completed',1,1)",
            &[&run.to_string(), &session.to_string()],
        );
    }
    // One whose terminal never opened.
    let unopened = run(4)?;
    sql(
        "INSERT INTO schedule_terminal_runs(run) VALUES(?)",
        &[&unopened.to_string()],
    );
    // It was run by hand.
    let request = Uuid::new_v4();
    sql(
        "INSERT INTO manual_schedule_runs VALUES(?,?,?)",
        &[
            &request.to_string(),
            &job.id.to_string(),
            &unopened.to_string(),
        ],
    );
    // A skipped run of long ago.
    chats.record_missed_run(&job, slot(4) - 8 * 24 * 60 * MINUTE)?;
    for n in 5..140 {
        chats.record_missed_run(&job, slot(n))?;
    }

    let bot = job.bot.to_string();
    let kept = groups::ids(&chats.db, "SELECT chat FROM bot_work WHERE bot=?", &bot)?;
    assert_eq!(kept.len(), 100 + 3);
    for (run, stays) in [
        (talked, true),
        (waits, true),
        (terminals[0], false),
        (terminals[1], true),
        (unopened, false),
    ] {
        assert_eq!(kept.contains(&run.to_string()), stays);
        assert_eq!(chats.info(run).is_ok(), stays);
    }
    assert!(chats.is_run_terminal(session)?);
    let listed: Vec<_> = chats.list()?.into_iter().map(|chat| chat.id).collect();
    assert!(listed.contains(&talked));
    // The page reads the last hundred, newest first, and nothing before them.
    let history = chats.schedule_history(job.id, 100)?;
    assert_eq!((history.len(), history[0].slot_ms), (100, slot(139)));
    assert!(chats.schedule_runs(job.id, Some(slot(40)), 5)?["runs"][0].is_null());

    // The same request does not run it again.
    let saved = chats.schedule_by_id(job.id)?;
    let again = chats.run_schedule_once(&saved, request, Path::new("unused"))?;
    assert_eq!(again, unopened);

    // A clock that is set back comes to the slot of a removed run again.
    let slots = || {
        delete::count(
            &chats.db,
            "SELECT count(*) FROM scheduled_work WHERE schedule=?",
            &job.id.to_string(),
        )
    };
    assert_eq!(slots()?, 140);
    sql("UPDATE bot_schedules SET next_ms=?", &[&slot(20)]);
    assert_eq!(chats.claim_due(slot(20))?.unwrap().dispatch.chat, None);
    assert_eq!(chats.schedule_history(job.id, 1)?[0].slot_ms, slot(139));

    chats.delete_schedule(job.id)?;
    assert_eq!(slots()?, 103);
    let requests = "SELECT count(*) FROM manual_schedule_runs WHERE schedule=?";
    assert_eq!(delete::count(&chats.db, requests, &job.id.to_string())?, 0);
    Ok(())
}
