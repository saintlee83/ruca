use super::*;
use crate::{
    Store,
    chat::{
        runs::Plan,
        schedule::{look_around::Every, options::Options as RunOptions},
    },
};

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
    bot: Uuid,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let bot = chats.register_bot(root.path(), Provider::Claude, role("Planner"))?;
        Ok(Self { root, chats, bot })
    }

    /// An edit of the bot as it is now that only names an agent.
    fn edit(&self, provider: Provider) -> io::Result<Edit> {
        let bot = self.chats.bot(self.bot)?;
        Ok(Edit {
            bot: bot.id,
            revision: bot.role.revision()?,
            agent: bot.provider,
            role: bot.role,
            provider,
            settings: Settings::default(),
        })
    }

    fn switch(&self, provider: Provider) -> io::Result<Option<(Uuid, String)>> {
        let edit = self.edit(provider)?;
        let shown = self.chats.review_bot_agent(&edit)?;
        self.chats.switch_bot_agent(&edit, &shown, None)
    }

    fn turn(&self, chat: Uuid, state: &str) -> (u64, Uuid) {
        let session = Uuid::new_v4();
        self.sql(
            "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,'Check it','Done',?,?)",
            params![chat.to_string(), session.to_string(), state, now()],
        );
        (self.chats.db.last_insert_rowid() as u64, session)
    }

    fn sql(&self, sql: &str, params: impl rusqlite::Params) {
        assert_eq!(self.chats.db.execute(sql, params).unwrap(), 1, "{sql}");
    }

    fn agent(&self, chat: Uuid) -> Provider {
        self.chats.info(chat).unwrap().provider
    }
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

#[test]
fn a_new_agent_starts_fresh_and_every_conversation_keeps_the_one_it_has() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, bot) = (&f.chats, f.bot);
    let home = chats.open_bot_thread(bot, HOME)?;
    f.turn(home, "completed");
    f.sql(
        "UPDATE chats SET thread='claude-session' WHERE id=?",
        [home.to_string()],
    );
    chats.queue_add(home, "Later".into())?;
    chats.edit_memory(bot, None, Some("Likes tests"), None)?;
    let group: Uuid = chats
        .create_group("Team", &[bot])?
        .id
        .parse()
        .map_err(io::Error::other)?;
    let answer = chats.create(f.root.path(), Provider::Claude)?;
    f.sql(
        "INSERT INTO bot_group_chats SELECT ?1,g,bot,generation,?2 FROM bot_group_members WHERE g=?1",
        params![group.to_string(), answer.to_string()],
    );
    f.turn(answer, "failed");
    chats.save_prompt(bot, "Nightly", "Check it")?;
    let tied = chats.schedule(bot, "Nightly", 3600, false, true)?;
    let args = RunOptions {
        extra_args: Some("--model opus".into()),
        ..Default::default()
    };
    chats.set_schedule_options(tied, &args)?;
    chats.save_prompt(bot, "Weekly", "Check it")?;
    let free = chats.schedule(bot, "Weekly", 3600, false, true)?;
    chats.set_look_around(bot, Some(Every::Morning))?;

    // An agent that can look around loses none of it.
    assert!(
        !chats
            .review_bot_agent(&f.edit(Provider::Codex)?)?
            .look_around
    );
    let mut edit = f.edit(Provider::Gemini)?;
    edit.role = role("Reviewer");
    edit.settings = Settings {
        model: Some("gemini-2.5-pro".into()),
        permission: Some("accept-edits".into()),
        ..Default::default()
    };
    let shown = chats.review_bot_agent(&edit)?;
    assert_eq!(
        shown,
        Effects {
            home: true,
            chats: 2,
            queued: 1,
            groups: 1,
            automations: vec!["Nightly".into()],
            look_around: true,
        }
    );
    let revision = chats.group(group)?.revision;
    let kept = chats.switch_bot_agent(&edit, &shown, Some("full-access"))?;
    assert_eq!(kept, Some((home, "Home Chat · Claude".into())));
    let saved = chats.bot(bot)?;
    assert_eq!(
        (saved.provider, saved.role.name.as_str()),
        (Provider::Gemini, "Reviewer")
    );
    assert_eq!(saved.settings, edit.settings);

    // What was said stays with its agent, session, unsent message and bot.
    assert_eq!(f.agent(home), Provider::Claude);
    assert_eq!(chats.thread(home)?.as_deref(), Some("claude-session"));
    assert_eq!(chats.queue_list(home)?.len(), 1);
    assert_eq!(chats.bot_of_chat(home)?, Some(bot));
    assert_eq!(f.agent(answer), Provider::Claude);
    assert_eq!(chats.memory_facts(bot, None, 9)?.len(), 1);

    let fresh = chats.open_bot_thread(bot, HOME)?;
    assert_ne!(fresh, home);
    assert_eq!(f.agent(fresh), Provider::Gemini);
    let options = chats.stored_options(fresh)?;
    assert_eq!(options.model.as_deref(), Some("gemini-2.5-pro"));
    assert_eq!(options.permission.as_deref(), Some("accept-edits"));
    // Its next answer in the group begins another conversation.
    assert_eq!(chats.group(group)?.revision, revision + 1);
    assert_eq!(
        chats.review_bot_agent(&f.edit(Provider::Claude)?)?.groups,
        0
    );

    assert!(chats.schedule_by_id(free)?.enabled);
    let job = chats.schedule_by_id(tied)?;
    assert!(!job.enabled);
    assert_eq!(job.options, args);
    let error = chats.set_schedule_enabled(tied, true).unwrap_err();
    assert!(error.to_string().contains("Extra arguments"), "{error}");
    chats.set_schedule_options(tied, &RunOptions::default())?;
    chats.set_schedule_enabled(tied, true)?;
    assert!(chats.look_schedule(bot)?.is_none_or(|job| !job.enabled));

    // Each kept Home Chat has a name of its own.
    f.turn(fresh, "completed");
    f.switch(Provider::Claude)?;
    f.turn(chats.open_bot_thread(bot, HOME)?, "completed");
    let (_, name) = f.switch(Provider::Codex)?.unwrap();
    assert_eq!(name, "Home Chat · Claude 2");
    Ok(())
}

#[test]
fn an_unused_home_chat_goes_to_the_new_agent_with_the_permission_chosen_in_it() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, bot) = (&f.chats, f.bot);
    assert_eq!(f.switch(Provider::Codex)?, None);
    // None is made for a bot that had none.
    assert!(chats.bot_threads(bot, None, 9)?.is_empty());
    let home = chats.open_bot_thread(bot, HOME)?;
    let pick = codex::Selection {
        model: Some("gpt-5.6-terra".into()),
        effort: Some("high".into()),
        fast: false,
    };
    chats.change_options(home, Some(pick.model.clone()), None, Some(&pick))?;
    chats.set_permission(home, Some("ask"))?;

    let edit = f.edit(Provider::Claude)?;
    let shown = chats.review_bot_agent(&edit)?;
    assert!(!shown.home);
    assert_eq!(
        chats.switch_bot_agent(&edit, &shown, Some("full-access"))?,
        None
    );
    assert_eq!(chats.open_bot_thread(bot, HOME)?, home);
    assert_eq!(f.agent(home), Provider::Claude);
    let options = chats.stored_options(home)?;
    assert_eq!((options.model, options.reasoning_effort), (None, None));
    assert_eq!(options.permission.as_deref(), Some("ask"));

    // Something prepared in it is not taken along.
    chats.options(home, None, Some(Some("Ship it".into())))?;
    assert_eq!(f.switch(Provider::Codex)?.map(|(chat, _)| chat), Some(home));
    assert_eq!(f.agent(home), Provider::Claude);
    Ok(())
}

#[test]
fn a_bot_at_work_or_changed_elsewhere_keeps_its_agent() -> io::Result<()> {
    let f = Fixture::new()?;
    let (chats, bot) = (&f.chats, f.bot);
    let home = chats.open_bot_thread(bot, HOME)?;
    let edit = f.edit(Provider::Codex)?;
    let shown = chats.review_bot_agent(&edit)?;
    let refused = || {
        let error = chats.switch_bot_agent(&edit, &shown, None).unwrap_err();
        assert_eq!(chats.bot(bot).unwrap().provider, Provider::Claude);
        error.to_string()
    };
    let (turn, _) = f.turn(home, "queued");
    assert!(refused().contains("then change its agent"), "{}", refused());
    assert!(chats.review_bot_agent(&edit).is_err());
    f.sql("UPDATE turns SET state='completed' WHERE number=?", [turn]);
    // The Home Chat is no longer the empty one that was shown.
    assert!(refused().contains("since you were asked"), "{}", refused());

    let runs = chats.runs(f.root.path())?;
    let run = Uuid::new_v4();
    runs.create(run, "Ship the release")?;
    chats.save_prompt(bot, "check", "Check it")?;
    let task = Uuid::new_v4();
    let plan = Plan {
        id: task,
        bot,
        saved: "check".into(),
        parent: None,
        requires: vec![],
    };
    runs.add_task(run, plan)?;
    assert!(refused().contains("“Ship the release”"), "{}", refused());

    // Its finished worker stays readable, also where an earlier Ruca made the views.
    let worker = chats.insert_task(&chats.bot(bot)?, "check")?;
    let (turn, _) = f.turn(worker, "completed");
    chats
        .db
        .execute_batch(
            "DROP VIEW run_dispatch_sources;
             CREATE VIEW run_dispatch_sources AS
                SELECT w.task,k.run,k.bot,r.workspace,w.chat,w.turn,t.session,t.state AS turn_state,
                    t.finished,r.state AS run_state,t.answer!='' OR t.error IS NOT NULL AS has_output,c.provider
                FROM run_workers w
                JOIN run_tasks k ON k.id=w.task
                JOIN local_runs r ON r.id=k.run
                JOIN bots b ON b.id=k.bot AND b.cwd=r.workspace
                JOIN chats c ON c.id=w.chat AND c.cwd=r.workspace AND c.provider=b.provider
                JOIN bot_work a ON a.chat=w.chat AND a.bot=k.bot
                JOIN turns t ON t.chat=w.chat AND t.number=w.turn AND t.prompt=k.prompt;",
        )
        .map_err(db_err)?;
    f.sql(
        "INSERT INTO run_workers(task,chat,turn,created) VALUES(?,?,?,1)",
        params![task.to_string(), worker.to_string(), turn],
    );
    f.sql("UPDATE local_runs SET state='stopped'", []);
    f.switch(Provider::Codex)?;
    let done = runs.worker(run, task)?;
    assert_eq!(
        (done.task.state.as_str(), done.answer.as_str()),
        ("completed", "Done")
    );

    // Another window still shows the agent so far.
    let mut stale = edit.clone();
    stale.provider = Provider::Claude;
    for error in [
        chats.edit_bot(&stale).unwrap_err(),
        chats.review_bot_agent(&edit).unwrap_err(),
    ] {
        assert!(error.to_string().contains("changed elsewhere"), "{error}");
    }
    let mut own = f.edit(Provider::Codex)?;
    own.settings.model = Some("gpt-5.6-terra".into());
    chats.rename_bot(bot, "Elsewhere")?;
    assert!(chats.edit_bot(&own).is_err());
    assert_eq!(chats.bot(bot)?.settings, Settings::default());
    own.revision = chats.bot(bot)?.role.revision()?;
    assert_eq!(chats.edit_bot(&own)?.settings, own.settings);
    Ok(())
}
