//! Automations that open in a terminal: the real scheduler and session worker, no window, and a
//! fake agent that says what the test tells it to.
#![cfg(unix)]
use ruca_sessions::{
    State, Store, Uuid, agent_report,
    chat::{
        Chats, Provider,
        bots::Role,
        schedule::{
            Options, Run, Schedule,
            local::{BotTarget, Save, Target, Timing},
        },
    },
};
use std::{
    ffi::OsString,
    fs, io,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

const PROMPT: &str = "- Audit \"it\" $(touch made) `touch made`; it's fine\n두 번째";

/// `say-SESSION` holds a word to report with the hooks' script, or `exit N`.
const CLAUDE: &str = r#"#!/bin/sh
echo started >>"$TEST_ROOT/starts"
for arg in "$@"; do printf '%s\0' "$arg"; done >"$TEST_ROOT/args"
say=$TEST_ROOT/say-$RUCA_TERMINAL_HANDLE
while :; do
  if [ -e "$say" ]; then
    word=$(cat "$say")
    rm "$say"
    case $word in
      exit*) exit "${word#exit }" ;;
      StopFailure) word=done; json='{"hook_event_name":"StopFailure"}' ;;
      *) json='{}' ;;
    esac
    echo "$json" | /bin/sh "$RUCA_HOME/agent-hooks/status.sh" claude "$word" "$$"
  fi
  sleep 0.05
done
"#;

const CODEX: &str = r#"#!/bin/sh
printf '\033]7501;state=idle:app=codex\033\\\033]7501;state=working:app=codex\033\\'
printf '\033]7501;state=error:app=codex\033\\\033]7501;state=done:app=codex\033\\'
sleep 60
"#;

/// Says which one it is, and at once that it is done, as its plugin does.
const OPENCODE: &str = r#"#!/bin/sh
umask 077
{ printf '%s\0' "${0##*/}"; for arg in "$@"; do printf '%s\0' "$arg"; done; } >"$TEST_ROOT/args"
printf 'done %s opencode\n' "$$" >"$RUCA_HOME/sessions/$RUCA_TERMINAL_HANDLE/agent-report"
sleep 60
"#;

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
    path: OsString,
    store: Store,
    chats: Chats,
    db: rusqlite::Connection,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for session in self.store.list().into_iter().flatten() {
            let _ = self.store.open(session.id).and_then(|s| {
                s.stop()?;
                // Its worker still needs the folder.
                s.wait_stopped(Instant::now() + Duration::from_secs(10))
            });
        }
    }
}

#[track_caller]
fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(90);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn fixture() -> io::Result<Fixture> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let project = root.join("app");
    let bin = root.join("bin");
    for folder in [&project, &bin] {
        fs::create_dir(folder)?;
    }
    for (name, text) in [("claude", CLAUDE), ("codex", CODEX)] {
        fs::write(bin.join(name), text)?;
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o700))?;
    }
    let profile = root.join("profile");
    let store = Store::at(&profile)?;
    agent_report::set_script(&profile, true)?;
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let chats = store.chats()?;
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    db.busy_timeout(Duration::from_secs(10)).unwrap();
    Ok(Fixture {
        _temp: temp,
        root,
        project,
        path,
        store,
        chats,
        db,
    })
}

fn terminal() -> Options {
    Options {
        terminal: true,
        ..Default::default()
    }
}

impl Fixture {
    fn save(&self, provider: Provider, options: Options) -> io::Result<Schedule> {
        self.chats.save_schedule(
            Save::Create { enabled: true },
            Target::Workspace {
                cwd: &self.project,
                provider,
            },
            "Audit",
            PROMPT,
            Timing::Interval(3600),
            Some(options),
        )
    }

    /// One pass of the scheduler, with the automation due. Whether every run could start.
    fn dispatch(&self, job: &Schedule) -> bool {
        self.db
            .execute("UPDATE scheduled_work SET slot=slot-7200000", [])
            .unwrap();
        self.db
            .execute(
                "UPDATE bot_schedules SET next_ms=1000 WHERE id=?",
                [job.id.to_string()],
            )
            .unwrap();
        Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .args(["scheduler", "--once"])
            .env("RUCA_HOME", self.root.join("profile"))
            .env("PATH", &self.path)
            .env("TEST_ROOT", &self.root)
            .output()
            .unwrap()
            .status
            .success()
    }

    fn runs(&self, job: &Schedule) -> Vec<Run> {
        self.chats.schedule_history(job.id, 20).unwrap()
    }

    fn latest(&self, job: &Schedule) -> Run {
        self.runs(job).remove(0)
    }

    /// Tells the agent of the latest run what to report.
    fn say(&self, job: &Schedule, word: &str) {
        let next = self.root.join("next");
        fs::write(&next, word).unwrap();
        fs::rename(next, self.word(self.latest(job).session.unwrap())).unwrap();
    }

    fn word(&self, session: Uuid) -> PathBuf {
        self.root.join(format!("say-{session}"))
    }

    fn until(&self, job: &Schedule, state: &str) -> Run {
        wait(state, || self.latest(job).state == state);
        self.latest(job)
    }

    fn state(&self, session: Uuid) -> State {
        self.store.open(session).unwrap().info().unwrap().state
    }

    fn age(&self, column: &str, ms: u64) {
        let sql = format!("UPDATE schedule_terminal_runs SET {column}={column}-?");
        self.db.execute(&sql, [ms]).unwrap();
    }
}

#[test]
fn a_run_works_in_a_terminal_and_ends_with_its_turn_not_with_the_terminal() -> io::Result<()> {
    let f = fixture()?;
    let extra_args = Some("--model opus".to_owned());
    let job = f.save(
        Provider::Claude,
        Options {
            extra_args,
            ..terminal()
        },
    )?;
    assert!(f.chats.schedule_by_id(job.id)?.options.terminal);
    assert!(f.dispatch(&job));
    wait("the agent starts", || f.root.join("args").exists());
    assert!(matches!(
        f.latest(&job).state.as_str(),
        "starting" | "running"
    ));
    // As its own words, never through a shell.
    let words = ["--model", "opus", "--", PROMPT];
    wait("its arguments", || {
        fs::read_to_string(f.root.join("args")).unwrap() == format!("{}\0", words.join("\0"))
    });
    f.say(&job, "working");
    let run = f.until(&job, "running");
    let session = run.session.unwrap();
    assert!(run.in_terminal && run.turn.is_none());
    // Its empty chat is in no list, and it cannot be canceled as a chat's turn.
    assert!(f.chats.list()?.is_empty());
    let refused = f.chats.cancel_schedule_run(job.id, run.id).unwrap_err();
    assert!(refused.to_string().contains("Stop it there"), "{refused}");
    f.say(&job, "waiting");
    f.until(&job, "waiting");
    let waiting = f.chats.waiting_runs()?;
    assert_eq!((waiting[0].session, waiting.len()), (session, 1));
    assert_eq!(waiting[0].workspace, f.project);
    // While it waits, the next slot starts no second agent.
    assert!(f.dispatch(&job));
    assert_eq!(f.runs(&job).len(), 1);
    f.say(&job, "working");
    f.until(&job, "running");
    f.say(&job, "done");
    f.until(&job, "completed");
    assert_eq!(f.state(session), State::Running);
    assert!(f.chats.waiting_runs()?.is_empty());
    // What the user goes on to do there is not the run's.
    f.say(&job, "working");
    wait("the word is taken", || !f.word(session).exists());
    f.store.open(session)?.stop()?;
    wait("the terminal ends", || f.state(session) == State::Stopped);
    assert_eq!(f.latest(&job).state, "completed");
    let starts = fs::read_to_string(f.root.join("starts"))?;
    assert_eq!(starts.lines().count(), 1);
    assert!(!f.project.join("made").exists());
    Ok(())
}

#[test]
fn a_run_ends_with_an_error_or_with_its_terminal() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, terminal())?;
    let started = || {
        assert!(f.dispatch(&job));
        f.say(&job, "working");
        f.until(&job, "running").session.unwrap()
    };
    started();
    f.say(&job, "StopFailure");
    let run = f.until(&job, "failed");
    assert_eq!(
        run.error.as_deref(),
        Some("The agent ended its turn with an error.")
    );
    started();
    f.say(&job, "exit 3");
    let run = f.until(&job, "failed");
    assert_eq!(
        run.error.as_deref(),
        Some("The agent ended with exit code 3.")
    );
    started();
    f.say(&job, "exit 0");
    f.until(&job, "completed");
    let session = started();
    f.store.open(session)?.stop()?;
    f.until(&job, "interrupted");
    assert!(f.dispatch(&job));
    f.say(&job, "exit 0");
    let run = f.until(&job, "failed");
    assert!(run.error.unwrap().contains("before it started"));
    assert_eq!(f.runs(&job).len(), 5);
    Ok(())
}

#[test]
fn codex_says_it_in_the_terminal_and_its_first_end_counts() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Codex, terminal())?;
    assert!(f.dispatch(&job));
    f.until(&job, "failed");
    Ok(())
}

#[test]
fn opencode_2_is_chosen_like_in_a_chat_and_keeps_its_own_arguments() -> io::Result<()> {
    let mut f = fixture()?;
    let bin = f.root.join("bin");
    // Without an OpenCode of this machine.
    f.path = std::env::join_paths([bin.clone(), "/usr/bin".into(), "/bin".into()]).unwrap();
    agent_report::set_plugin(&f.root.join("profile"), true)?;
    let job = f.save(Provider::OpenCode, terminal())?;
    let prompt = format!(" {PROMPT}");
    let second = ["opencode2", "--standalone", "--prompt", &prompt];
    let first = ["opencode", "--prompt", &prompt];
    let runs = |words: &[&str]| {
        assert!(f.dispatch(&job), "{:?}", f.latest(&job).error);
        f.until(&job, "completed");
        let args = fs::read_to_string(f.root.join("args")).unwrap();
        assert_eq!(args, format!("{}\0", words.join("\0")));
    };
    let install = |name| {
        fs::write(bin.join(name), OPENCODE)?;
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o700))
    };
    install("opencode2")?;
    runs(&second);
    install("opencode")?;
    runs(&second);
    fs::remove_file(bin.join("opencode2"))?;
    runs(&first);
    Ok(())
}

#[test]
fn a_silent_run_asks_for_the_user_and_is_not_watched_for_good() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, terminal())?;
    assert!(f.dispatch(&job));
    assert_eq!(f.latest(&job).state, "starting");
    f.age("started", 3 * 60 * 1000);
    let run = f.latest(&job);
    assert_eq!(run.state, "waiting");
    assert!(run.error.unwrap().contains("trust the folder"));
    assert_eq!(f.chats.waiting_runs()?.len(), 1);
    // It can still start.
    f.say(&job, "working");
    f.until(&job, "running");
    f.age("started", 6 * 60 * 60 * 1000);
    let run = f.latest(&job);
    assert_eq!(run.state, "interrupted");
    assert!(run.error.unwrap().contains("6 hours"));
    Ok(())
}

#[test]
fn a_claimed_terminal_is_never_opened_twice() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, terminal())?;
    assert!(f.dispatch(&job));
    f.say(&job, "working");
    let run = f.until(&job, "running");
    f.say(&job, "done");
    f.until(&job, "completed");
    // Another scheduler takes the same run for one that still waits to start.
    f.db.execute(
        "INSERT INTO schedule_run_options(chat,schedule,state) VALUES(?,?,'deferred')",
        [run.id.to_string(), job.id.to_string()],
    )
    .unwrap();
    f.chats.dispatch_checked(&f.root)?;
    let run_again = f.latest(&job);
    assert_eq!((run_again.id, run_again.session), (run.id, run.session));
    assert_eq!(run_again.state, "completed");
    assert_eq!(f.store.list()?.len(), 1);
    // Ruca ended after it claimed the session and before that was published.
    let gone = Uuid::new_v4().to_string();
    f.db.execute(
        "UPDATE schedule_terminal_runs SET session=?,state='starting',finished=NULL WHERE run=?",
        [gone, run.id.to_string()],
    )
    .unwrap();
    assert_eq!(f.latest(&job).state, "starting");
    f.age("started", 2 * 60 * 1000);
    assert_eq!(f.latest(&job).state, "interrupted");
    assert!(f.dispatch(&job));
    assert_eq!(f.runs(&job).len(), 2);
    Ok(())
}

#[test]
fn older_finished_terminals_nobody_looked_at_are_closed() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, terminal())?;
    for run in 1..=5 {
        assert!(f.dispatch(&job));
        wait("each run", || f.runs(&job).len() == run);
        f.say(&job, "working");
        f.until(&job, "running");
        f.say(&job, "done");
        f.until(&job, "completed");
    }
    let sessions: Vec<_> = f.runs(&job).iter().map(|r| r.session.unwrap()).collect();
    let close = || {
        f.db.execute("UPDATE bot_schedules SET enabled=0", [])
            .unwrap();
        f.chats.dispatch_due(&f.root).unwrap();
    };
    close();
    assert!(sessions.iter().all(|id| f.state(*id) == State::Running));
    f.store.open(sessions[4])?.resize(30, 90)?;
    f.age("finished", 11 * 60 * 1000);
    close();
    wait("the older one closes", || {
        f.state(sessions[3]) == State::Stopped
    });
    // Time for one that was stopped by mistake to end.
    std::thread::sleep(Duration::from_secs(1));
    for kept in [0, 1, 2, 4] {
        assert_eq!(f.state(sessions[kept]), State::Running, "{kept}");
    }
    assert!(f.runs(&job).iter().all(|run| run.state == "completed"));
    Ok(())
}

#[test]
fn a_full_terminal_limit_closes_only_the_finished_terminals_it_needs() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, terminal())?;
    let other = f.save(Provider::Claude, terminal())?;
    let started = |job| {
        assert!(f.dispatch(job), "{:?}", f.latest(job).error);
        f.say(job, "working");
        f.until(job, "running").session.unwrap()
    };
    let finished = |job| {
        let session = started(job);
        f.say(job, "done");
        f.until(job, "completed");
        session
    };
    f.store.capacity(Some(Some(4)))?;
    let argv = ["/bin/sleep".into(), "600".into()];
    let worker = env!("CARGO_BIN_EXE_ruca-session").as_ref();
    let own = f.store.start(&f.project, &argv, worker)?.id();
    let viewed = finished(&job);
    f.store.open(viewed)?.resize(30, 90)?;
    let oldest = finished(&other);
    let newer = finished(&job);
    let busy = started(&other);
    assert_eq!(f.state(oldest), State::Stopped);
    assert_eq!(f.state(newer), State::Running);
    let last = finished(&job);
    assert_eq!(f.state(newer), State::Stopped);
    let refused = || {
        assert!(!f.dispatch(&job));
        let run = f.latest(&job);
        assert!(run.error.unwrap().contains("capacity"));
        // Time for one that was stopped by mistake to end.
        std::thread::sleep(Duration::from_secs(1));
        for kept in [own, viewed, busy, last] {
            assert_eq!(f.state(kept), State::Running);
        }
    };
    // The only one that may be closed would not make enough room.
    f.store.capacity(Some(Some(3)))?;
    refused();
    f.store.capacity(Some(Some(4)))?;
    f.store.open(last)?.resize(30, 90)?;
    refused();
    Ok(())
}

#[test]
fn a_terminal_is_refused_where_nobody_would_hear_that_the_agent_is_done() -> io::Result<()> {
    let f = fixture()?;
    let refused = |provider, options| f.save(provider, options).unwrap_err().to_string();
    for provider in [Provider::Gemini, Provider::Copilot] {
        assert!(refused(provider, terminal()).contains("only with"));
    }
    let reuse = Options {
        reuse_session: true,
        ..terminal()
    };
    assert!(refused(Provider::Claude, reuse).contains("fresh session"));
    let role = Role {
        name: "Inspector".into(),
        purpose: "Inspect".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let bot = f.chats.register_bot(&f.project, Provider::Claude, role)?;
    let bot = BotTarget::capture(&f.chats.bot(bot)?)?;
    let personal = f.chats.save_schedule(
        Save::Create { enabled: true },
        Target::Bot(&bot),
        "Audit",
        "Audit",
        Timing::Interval(3600),
        Some(terminal()),
    );
    assert!(personal.is_err());
    let unavailable = |provider| agent_report::unavailable(&f.root.join("profile"), provider);
    for provider in [Provider::Gemini, Provider::Copilot] {
        assert!(unavailable(provider).is_some());
    }
    // Turned off after it was saved: the run says so and no agent starts.
    let job = f.save(Provider::Claude, terminal())?;
    agent_report::set_script(&f.root.join("profile"), false)?;
    assert!(unavailable(Provider::Codex).is_none());
    assert!(unavailable(Provider::OpenCode).is_some());
    assert!(!f.dispatch(&job));
    let run = f.latest(&job);
    assert_eq!((run.state.as_str(), run.session), ("failed", None));
    assert!(run.error.unwrap().contains("Agent status hooks"));
    assert!(!f.root.join("starts").exists());
    Ok(())
}

#[test]
fn a_profile_of_an_earlier_ruca_gets_the_tables_and_keeps_its_automations() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, Options::default())?;
    f.db.execute_batch(
        "DROP VIEW ended_unstarted_runs; DROP TRIGGER schedule_terminal_removed;
         DROP TABLE schedule_terminals; DROP TABLE schedule_terminal_runs;
         CREATE VIEW ended_unstarted_runs AS SELECT chat FROM schedule_run_options WHERE 0;",
    )
    .unwrap();
    let chats = f.store.chats()?;
    assert_eq!(chats.schedule_by_id(job.id)?, job);
    assert!(!job.options.terminal);
    let changed = chats.set_schedule_options(job.id, &terminal())?;
    assert!(changed.options.terminal);
    chats.delete_schedule(job.id)?;
    let left: u32 =
        f.db.query_row("SELECT count(*) FROM schedule_terminals", [], |r| r.get(0))
            .unwrap();
    assert_eq!(left, 0);
    Ok(())
}
