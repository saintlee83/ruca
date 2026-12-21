//! A disposable linked checkout and slot. Nothing here starts a provider,
//! runs Git or searches the user's installed programs.
use super::*;
use ruca_workspace::{Project, ProjectKind};

struct Linked {
    _tmp: tempfile::TempDir,
    profile: PathBuf,
    cwd: PathBuf,
    admin: PathBuf,
    bot: Uuid,
    chat: Uuid,
    schedule: Uuid,
    slot: u64,
}

impl Linked {
    fn new() -> io::Result<Self> {
        let tmp = tempfile::tempdir()?;
        let base = ruca_workspace::canonical_path(tmp.path())?;
        let profile = base.join("profile");
        let chats = Store::at(&profile)?.chats()?;
        let cwd = base.join("linked");
        let primary = base.join("primary");
        let admin = primary.join(".git/worktrees/child");
        fs::create_dir(&cwd)?;
        fs::create_dir_all(&admin)?;
        fs::write(
            cwd.join(".git"),
            "gitdir: ../primary/.git/worktrees/child\n",
        )?;
        fs::write(admin.join("gitdir"), "../../../../linked/.git\n")?;
        fs::write(admin.join("commondir"), "../..\n")?;
        let project = Project {
            path: primary,
            name: "fixture".into(),
            kind: ProjectKind::Git,
        };
        let catalog = serde_json::json!({"version":1,"projects":[project]});
        fs::write(profile.join("projects.json"), serde_json::to_vec(&catalog)?)?;
        let bot = register(&chats, &cwd)?;
        chats.save_prompt(bot, "Report", "planned input")?;
        let schedule = chats.schedule(bot, "Report", 3600, false, true)?;
        let chat = chats.insert_task(&chats.bot(bot)?, "Report")?;
        let slot = now();
        chats
            .db
            .execute(
                "INSERT INTO scheduled_work(schedule,slot,chat) VALUES(?,?,?)",
                params![schedule.to_string(), slot, chat.to_string()],
            )
            .map_err(db_err)?;
        Ok(Self {
            _tmp: tmp,
            profile,
            cwd,
            admin,
            bot,
            chat,
            schedule,
            slot,
        })
    }

    fn chats(&self) -> io::Result<Chats> {
        Store::at(&self.profile)?.chats()
    }

    fn failed(&self) -> io::Result<Review> {
        let chats = self.chats()?;
        let reservation = chats.capture_reservation(self.schedule, self.chat);
        let id = reservation
            .captured
            .as_ref()
            .expect("valid linked checkout")
            .run;
        chats.record_task_failure(self.chat, &io::Error::other("no worker"), Some(reservation))?;
        self.chats()?.review_bot_run(self.bot, self.chat, id)
    }

    fn rejected(&self, review: &Review) -> io::Result<()> {
        let chats = self.chats()?;
        assert!(
            chats
                .review_bot_run(self.bot, self.chat, review.run)
                .is_err()
        );
        assert!(chats.admit_run_again(review).is_err());
        assert!(chats.work(self.bot, 1)?[0].run_id.is_none());
        assert!(chats.history(self.chat, None, 1)?.is_empty());
        assert!(!chats.run_receipt(self.bot, self.chat, review.run)?.1);
        Ok(())
    }
}

#[test]
fn replacing_admin_or_common_storage_does_not_redirect_the_original_slot() -> io::Result<()> {
    let f = Linked::new()?;
    let review = f.failed()?;
    let old = f.admin.with_file_name("prior");
    fs::rename(&f.admin, &old)?;
    fs::create_dir(&f.admin)?;
    for file in ["gitdir", "commondir"] {
        fs::copy(old.join(file), f.admin.join(file))?;
    }
    f.rejected(&review)?;
    fs::remove_dir_all(&f.admin)?;
    fs::rename(&old, &f.admin)?;
    assert_eq!(
        f.chats()?.review_bot_run(f.bot, f.chat, review.run)?,
        review
    );
    let common = f.admin.parent().unwrap().parent().unwrap();
    let previous = common.with_file_name("old.git");
    fs::rename(common, &previous)?;
    fs::create_dir(common)?;
    fs::rename(previous.join("worktrees"), common.join("worktrees"))?;
    f.rejected(&review)
}

#[test]
fn editing_the_pointer_in_place_and_redirecting_the_backpointer_block_retries() -> io::Result<()> {
    let f = Linked::new()?;
    let review = f.failed()?;
    let path = f.cwd.join(".git");
    let original = fs::read(&path)?;
    let id = crate::control::file_id(&crate::control::open_directory(&path)?)?;
    // The same admin directory under a different pointer must be reviewed too.
    fs::write(&path, format!("gitdir: {}\n", f.admin.display()))?;
    assert_eq!(
        crate::control::file_id(&crate::control::open_directory(&path)?)?,
        id
    );
    f.rejected(&review)?;
    fs::write(&path, original)?;
    fs::write(f.admin.join("commondir"), "../../../elsewhere\n")?;
    f.rejected(&review)?;
    fs::write(f.admin.join("commondir"), "../..\n")?;
    fs::write(f.admin.join("gitdir"), "../../../../other/.git\n")?;
    f.rejected(&review)
}

#[test]
fn a_changed_checkout_between_reservation_and_failure_never_mints_a_receipt() -> io::Result<()> {
    let f = Linked::new()?;
    let chats = f.chats()?;
    let saved = chats.capture_reservation(f.schedule, f.chat);
    assert!(saved.captured.is_some());
    let moved = f.admin.with_file_name("moved");
    fs::rename(&f.admin, &moved)?;
    fs::write(
        f.cwd.join(".git"),
        "gitdir: ../primary/.git/worktrees/moved\n",
    )?;
    chats.record_task_failure(f.chat, &io::Error::other("no worker"), Some(saved))?;
    assert!(chats.work(f.bot, 1)?[0].run_id.is_none());
    assert!(!inbox::has(&chats.db, "bot_unstarted_runs")?);
    assert!(chats.history(f.chat, None, 1)?.is_empty());
    Ok(())
}

#[test]
fn unregistered_redirected_or_malformed_admin_paths_are_not_recovery_targets() -> io::Result<()> {
    let f = Linked::new()?;
    let chats = f.chats()?;
    let capture = || chats.capture_reservation(f.schedule, f.chat).captured;
    assert!(capture().is_some());
    let path = f.cwd.join(".git");
    let original = fs::read(&path)?;
    for invalid in [
        "",
        "gitdir: ../outside\n",
        "gitdir: ../primary/other/../.git/worktrees/child\n",
    ] {
        fs::write(&path, invalid)?;
        assert!(capture().is_none());
    }
    fs::write(&path, original)?;
    #[cfg(unix)]
    {
        let real = f.admin.with_file_name("real");
        fs::rename(&f.admin, &real)?;
        std::os::unix::fs::symlink(&real, &f.admin)?;
        assert!(capture().is_none());
        fs::remove_file(&f.admin)?;
        fs::rename(&real, &f.admin)?;
    }
    fs::remove_file(f.profile.join("projects.json"))?;
    assert!(capture().is_none());
    Ok(())
}

#[test]
fn an_old_file_id_only_receipt_cannot_be_backfilled_from_current_git_metadata() -> io::Result<()> {
    let f = Linked::new()?;
    let current = f.failed()?;
    let chats = f.chats()?;
    let job = chats.schedule_by_id(f.schedule)?;
    let bot = chats.bot(f.bot)?;
    let cwd = crate::control::file_id(&crate::control::open_directory(&bot.cwd)?)?;
    let file = crate::control::file_id(&crate::control::open_directory(&bot.cwd.join(".git"))?)?;
    let definition = (
        job.id,
        job.bot,
        &job.name,
        &job.prompt,
        job.every_seconds,
        &job.schedule,
        &job.timezone,
    );
    let old = digest(
        &SHA256,
        &serde_json::to_vec(&(
            current.run,
            f.chat,
            f.slot,
            definition,
            &bot.role,
            bot.provider,
            bot.cwd.as_os_str(),
            cwd.as_slice(),
            Some(file.to_vec()),
            chats.memory_context(&bot.id.to_string())?,
        ))?,
    );
    assert_ne!(current.binding, old.as_ref());
    chats
        .db
        .execute(
            "UPDATE bot_unstarted_runs SET binding=? WHERE run=?",
            params![old.as_ref(), current.run.to_string()],
        )
        .map_err(db_err)?;
    let (legacy, spent) = chats.run_receipt(f.bot, f.chat, current.run)?;
    assert!(!spent);
    f.rejected(&legacy)
}
