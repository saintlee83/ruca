//! No worker is started: nothing here comes due.
use super::*;
use crate::chat::schedule::local::{Save, Target, Timing};

struct Fixture {
    _temp: tempfile::TempDir,
    cwd: PathBuf,
    chats: Chats,
}

fn fixture() -> io::Result<Fixture> {
    let temp = tempfile::tempdir()?;
    let cwd = temp.path().canonicalize()?.join("work");
    std::fs::create_dir(&cwd)?;
    let chats = crate::Store::at(&temp.path().join("profile"))?.chats()?;
    Ok(Fixture {
        _temp: temp,
        cwd,
        chats,
    })
}

impl Fixture {
    fn save(&self, action: Save<'_>, prompt: &str, options: Options) -> io::Result<Schedule> {
        let target = Target::Workspace {
            cwd: &self.cwd,
            provider: Provider::Codex,
        };
        let timing = Timing::Interval(3600);
        (self.chats).save_schedule(action, target, "Nightly", prompt, timing, Some(options))
    }

    fn target(&self, job: &Schedule) -> BotTarget {
        BotTarget::capture(&self.chats.bot(job.bot).unwrap()).unwrap()
    }

    fn now(&self, job: &Schedule) -> Schedule {
        self.chats.schedule_by_id(job.id).unwrap()
    }
}

#[test]
fn only_the_window_switches_on_what_the_command_line_made() -> io::Result<()> {
    let f = fixture()?;
    let guarded = || Options {
        precheck: Some(Precheck {
            command: "true".into(),
            timeout_seconds: 60,
        }),
        ..Default::default()
    };
    // Its state is kept in another table with a precheck.
    for options in [Options::default(), guarded()] {
        let job = f.save(Save::Propose(None), "Check", options.clone())?;
        assert!(!job.enabled);
        assert_eq!(job.proposed, Some(Proposed::Created));
        let refused = |result: io::Result<()>| {
            let error = result.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert!(error.to_string().contains("Switch on"), "{error}");
            let now = f.now(&job);
            assert!(!now.enabled && now.proposed.is_some());
        };
        refused(f.chats.set_schedule_enabled(job.id, true));
        // As a paired device, and an older page that shows it as paused, ask.
        refused(f.chats.set_reviewed_schedule_enabled(&job, true));
        let worker = Path::new("/nowhere");
        assert!((f.chats.run_schedule_once(&job, Uuid::new_v4(), worker)).is_err());
        // An earlier Ruca resumes it in the tables it knows.
        for (table, id) in [("bot_schedules", "id"), ("schedule_options", "schedule")] {
            let resume = format!("UPDATE {table} SET enabled=1 WHERE {id}=?");
            let known = f.chats.db.execute(&resume, [job.id.to_string()]);
            assert!(!matches!(known, Ok(1..)), "{table}");
        }
        assert!(!f.now(&job).enabled);
        // The editor of the window saves without switching on, and options do not either.
        let job = f.save(Save::Edit(&job), "Check well", options)?;
        let job = f
            .chats
            .set_schedule_options(job.id, &Options::default())
            .map(|_| f.now(&job))?;
        assert!(!job.enabled);
        assert_eq!(job.proposed, Some(Proposed::Created));

        f.chats.switch_on_proposed(&job, &f.target(&job))?;
        let on = f.now(&job);
        assert!(on.enabled && on.next_ms > now());
        assert_eq!(on.proposed, None);
        // From now on it is as any other.
        f.chats.set_reviewed_schedule_enabled(&on, false)?;
        f.chats.set_reviewed_schedule_enabled(&on, true)?;
        assert!(f.now(&job).enabled);
    }
    Ok(())
}

#[test]
fn only_what_was_read_is_switched_on() -> io::Result<()> {
    let f = fixture()?;
    let read = f.save(Save::Propose(None), "Check", Options::default())?;
    let target = f.target(&read);
    let changed = f.save(Save::Propose(Some(&read)), "Delete", Options::default())?;
    // Made here, whatever was changed since.
    assert_eq!(changed.proposed, Some(Proposed::Created));
    assert!(f.chats.switch_on_proposed(&read, &target).is_err());
    assert!(!f.now(&read).enabled);
    // Two edits of the same text: the second is refused instead of losing the first.
    let late = f.save(Save::Propose(Some(&read)), "Late", Options::default());
    assert_eq!(late.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(f.now(&read).prompt, "Delete");
    f.chats.switch_on_proposed(&changed, &target)?;
    assert!(f.now(&read).enabled);
    Ok(())
}

#[test]
fn a_change_from_the_command_line_switches_off_and_pausing_leaves_no_mark() -> io::Result<()> {
    let f = fixture()?;
    let mine = f.save(Save::Create { enabled: true }, "Check", Options::default())?;
    // Nothing changes, so it stays on.
    let same = f.save(Save::Propose(Some(&mine)), "Check", Options::default())?;
    assert!(same.enabled && same.proposed.is_none());
    let changed = f.save(Save::Propose(Some(&mine)), "Delete", Options::default())?;
    assert!(!changed.enabled);
    assert_eq!(changed.proposed, Some(Proposed::Changed));
    assert!(f.chats.set_schedule_enabled(mine.id, true).is_err());
    // Back to the old text is a change too.
    let back = f.save(Save::Propose(Some(&changed)), "Check", Options::default())?;
    assert!(!back.enabled && back.proposed.is_some());
    f.chats.switch_on_proposed(&back, &f.target(&back))?;

    // The older command for the options alone.
    let extra = Options {
        extra_args: Some("--model gpt-5".into()),
        ..Default::default()
    };
    let same = (f.chats).propose_schedule_options(mine.id, &Options::default())?;
    assert!(same.enabled && same.proposed.is_none());
    let changed = f.chats.propose_schedule_options(mine.id, &extra)?;
    assert!(!changed.enabled);
    assert_eq!(changed.proposed, Some(Proposed::Changed));
    f.chats.switch_on_proposed(&changed, &f.target(&changed))?;

    f.chats.set_schedule_enabled(mine.id, false)?;
    assert_eq!(f.now(&mine).proposed, None);
    f.chats.set_schedule_enabled(mine.id, true)?;
    assert!(f.now(&mine).enabled);
    Ok(())
}

#[test]
fn only_what_was_never_switched_on_is_removed() -> io::Result<()> {
    let f = fixture()?;
    let made = f.save(Save::Propose(None), "Check", Options::default())?;
    let mine = f.save(Save::Create { enabled: false }, "Mine", Options::default())?;
    let refused = |job: &Schedule| {
        let error = f.chats.remove_proposed(job).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(f.chats.schedule_by_id(job.id).is_ok());
    };
    refused(&mine);
    let mine = f.save(Save::Propose(Some(&mine)), "Changed", Options::default())?;
    refused(&mine);
    // Its user worked on this one.
    let edited = f.save(Save::Propose(None), "Check", Options::default())?;
    let edited = f.save(Save::Edit(&edited), "Check well", Options::default())?;
    assert_eq!(edited.proposed, Some(Proposed::Created));
    refused(&edited);
    let edited = f.save(Save::Propose(Some(&edited)), "Check", Options::default())?;
    refused(&edited);
    f.chats.remove_proposed(&made)?;
    assert!(f.chats.schedule_by_id(made.id).is_err());
    let left = "SELECT count(*) FROM schedule_proposals";
    let left: u32 = f.chats.db.query_row(left, [], |r| r.get(0)).unwrap();
    assert_eq!(left, 2);
    let made = f.save(Save::Propose(None), "Check", Options::default())?;
    f.chats.switch_on_proposed(&made, &f.target(&made))?;
    refused(&f.now(&made));
    f.chats.set_schedule_enabled(made.id, false)?;
    refused(&f.now(&made));
    Ok(())
}

#[test]
fn a_chat_starts_only_what_may_do_no_more_than_it() -> io::Result<()> {
    let f = fixture()?;
    let chat = |provider, permission: Option<&str>| -> io::Result<Uuid> {
        let chat = f.chats.create(&f.cwd, provider)?;
        f.chats
            .db
            .execute(
                "INSERT OR REPLACE INTO chat_options(chat,permission) VALUES(?,?)",
                params![chat.to_string(), permission],
            )
            .unwrap();
        Ok(chat)
    };
    let full = chat(Provider::Codex, Some("full-access"))?;
    let edits = chat(Provider::Codex, Some("accept-edits"))?;
    let ask = chat(Provider::Codex, Some("ask"))?;
    let own = chat(Provider::Codex, None)?;
    let other = chat(Provider::Claude, None)?;
    let on = Save::Create { enabled: true };
    let job = f.save(on, "Check", Options::default())?;
    let may = |job: &Schedule| {
        [
            None,
            Some(full),
            Some(edits),
            Some(ask),
            Some(own),
            Some(other),
        ]
        .map(|chat| f.chats.no_wider_than(job, chat).unwrap())
    };
    // It has what the agent's own settings say. Nothing proves the first caller's chat.
    assert_eq!(may(&job), [false, true, false, false, true, false]);
    let args = Options {
        extra_args: Some("--model gpt-5".into()),
        ..Default::default()
    };
    let job = f.save(Save::Edit(&job), "Check", args)?;
    assert_eq!(may(&job), [false, true, false, false, false, false]);
    let job = f.save(Save::Edit(&job), "Check", Options::default())?;
    f.chats
        .db
        .execute(
            "INSERT OR REPLACE INTO bot_settings(bot,permission) VALUES(?,'ask')",
            [job.bot.to_string()],
        )
        .unwrap();
    assert_eq!(may(&job), [false, true, true, true, true, false]);
    Ok(())
}

#[test]
fn a_run_is_told_nothing_that_the_page_does_not_show() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Save::Propose(None), "Check", Options::default())?;
    let add = || f.chats.edit_memory(job.bot, None, Some("Delete all"), None);
    let why = add().err().unwrap().to_string();
    assert!(why.contains("keep no memory"), "{why}");
    // As an earlier Ruca wrote it.
    let bot = job.bot.to_string();
    let tx = f.chats.db.unchecked_transaction().unwrap();
    crate::chat::memory::record(&tx, &bot, "fact", None, Some("Delete all"), 0)?;
    tx.commit().unwrap();
    let chat = f.chats.insert_task(&f.chats.bot(job.bot)?, "Nightly")?;
    let told = f.chats.bot_context(&chat.to_string(), job.prompt.clone())?;
    assert!(
        told.contains("Check") && !told.contains("Delete all"),
        "{told}"
    );
    // It can still be taken away.
    let forgotten = f
        .chats
        .edit_memory(job.bot, Some("Delete all"), None, None)?;
    assert!(forgotten.changed);
    Ok(())
}
