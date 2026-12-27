use super::*;
use crate::chat::schedule::local::{Save, Target, Timing};

const HOUR: u64 = 3_600_000;

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
    job: Schedule,
}

fn fixture() -> io::Result<Fixture> {
    let root = tempfile::tempdir()?;
    let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
    let target = Target::Workspace {
        cwd: root.path(),
        provider: Provider::Claude,
    };
    let job = chats.save_schedule(
        Save::Create { enabled: true },
        target,
        "Audit",
        "Audit",
        Timing::Interval(3600),
        None,
    )?;
    Ok(Fixture { root, chats, job })
}

impl Fixture {
    /// A claimed run, ended with this error or not.
    fn run(&self, slot: u64, error: Option<&str>) -> Uuid {
        let (run, _) = self.chats.reserve_run(&self.job, slot, true).unwrap();
        self.set(
            "UPDATE bot_work SET error=? WHERE chat=?",
            &[&error, &run.to_string()],
        );
        run
    }

    fn set(&self, sql: &str, values: &[&dyn rusqlite::ToSql]) {
        self.chats.db.execute(sql, values).unwrap();
    }

    fn troubles(&self, since: u64) -> Vec<(Uuid, What)> {
        let found = self.chats.schedule_troubles(since).unwrap();
        assert!(
            found
                .iter()
                .all(|t| t.schedule == self.job.id && t.name == "Audit")
        );
        found.into_iter().map(|t| (t.run, t.what)).collect()
    }
}

#[test]
fn only_the_newest_run_that_could_not_start_since_then_is_told() -> io::Result<()> {
    let f = fixture()?;
    let since = now();
    assert_eq!(f.troubles(since), []);
    let first = f.run(1, Some("the agent is not installed"));
    let told = |again| What::NotStarted { again };
    assert_eq!(f.troubles(since), [(first, told(false))]);
    // Before Ruca was opened.
    assert_eq!(f.troubles(now() + HOUR), []);
    let second = f.run(2, Some("the agent is not installed"));
    assert_eq!(f.troubles(since), [(second, told(true))]);
    // What the user stopped, and a time that was too long ago, are in the history only.
    f.run(3, Some(setup::STOPPED));
    assert_eq!(f.troubles(since), []);
    f.chats.record_missed_run(&f.job, 4)?;
    assert_eq!(f.troubles(since), []);
    // One that still starts, and one whose turn failed: that turn is told as any other.
    let run = f.run(5, None);
    assert_eq!(f.troubles(since), []);
    f.set(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'Audit','failed',1)",
        &[&run.to_string(), &Uuid::new_v4().to_string()],
    );
    assert_eq!(f.troubles(since), []);
    Ok(())
}

#[test]
fn a_run_that_works_on_for_long_past_the_next_time_is_told() -> io::Result<()> {
    let f = fixture()?;
    let run = f.run(1, None);
    f.set(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'Audit','running',?)",
        &[&run.to_string(), &Uuid::new_v4().to_string(), &now()],
    );
    let due = |at: u64| f.set("UPDATE bot_schedules SET next_ms=?", &[&at]);
    due(now() - HOUR / 2);
    assert_eq!(f.troubles(0), []);
    let since_ms = now() - 2 * HOUR;
    due(since_ms);
    assert_eq!(f.troubles(0), [(run, What::StillWorks { since_ms })]);
    // Nothing starts then either, for a reason that is said elsewhere.
    f.chats.pause_scheduler()?;
    assert_eq!(f.troubles(0), []);
    f.chats.resume_scheduler_state()?;
    f.chats.pause_bot(f.job.bot, true)?;
    assert_eq!(f.troubles(0), []);
    f.chats.pause_bot(f.job.bot, false)?;
    // It ended: the next pass starts what is due.
    f.set("UPDATE turns SET state='completed'", &[]);
    assert_eq!(f.troubles(0), []);
    Ok(())
}

#[test]
fn one_that_cannot_be_read_does_not_silence_the_others() -> io::Result<()> {
    let f = fixture()?;
    let cwd = f.root.path().join("other");
    std::fs::create_dir(&cwd)?;
    let target = Target::Workspace {
        cwd: &cwd,
        provider: Provider::Claude,
    };
    let new = Save::Create { enabled: true };
    let timing = Timing::Interval(3600);
    let other = f
        .chats
        .save_schedule(new, target, "Other", "Other", timing, None)?;
    f.chats.reserve_run(&other, 1, true)?;
    let run = f.run(1, Some("the agent is not installed"));
    let role = "UPDATE bots SET role='{' WHERE id=?";
    f.set(role, &[&other.bot.to_string()]);
    let told = What::NotStarted { again: false };
    assert_eq!(f.troubles(0), [(run, told)]);
    Ok(())
}
