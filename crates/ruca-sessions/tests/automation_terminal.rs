//! Automations that open in a terminal: the real scheduler and session worker, no window, and a
//! fake agent that says what the test tells it to.
#![cfg(unix)]
use ruca_sessions::{
    State, Store, Uuid, agent_report,
    chat::{
        Chats, Provider,
        bots::Role,
        schedule::{
            Options, Precheck, Run, Schedule,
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

/// `say-SESSION` holds a word to report with the hooks' script, or `exit N`. `gone` says that
/// the agent left, and `dialog` shows something that takes no paste. What is typed
/// lands in `typed-SESSION`.
const CLAUDE: &str = r#"#!/bin/sh
echo started >>"$TEST_ROOT/starts"
for arg in "$@"; do printf '%s\0' "$arg"; done >"$TEST_ROOT/args"
say=$TEST_ROOT/say-$RUCA_TERMINAL_HANDLE
stty raw -echo
cat </dev/tty >"$TEST_ROOT/typed-$RUCA_TERMINAL_HANDLE" 2>/dev/null &
printf '\033[?2004h'
while :; do
  if [ -e "$say" ]; then
    word=$(cat "$say")
    rm "$say"
    case $word in
      dialog) printf '\033[?2004l'; continue ;;
      gone) printf '\033]7501;state=clear\033\\'; continue ;;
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
# Another agent it started, whose end is not its own.
echo '{}' | /bin/sh "$RUCA_HOME/agent-hooks/status.sh" claude done "$$"
sleep 2
printf '\033]7501;state=error:app=codex\033\\\033]7501;state=done:app=codex\033\\'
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

fn reuse() -> Options {
    Options {
        reuse_session: true,
        ..terminal()
    }
}

/// The prompt as an agent gets it: one paste, then Enter.
fn pasted() -> String {
    format!("\x1b[200~{}\x1b[201~\r", PROMPT.replace('\n', "\r"))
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
        self.make_due(job);
        self.scheduler().output().unwrap().status.success()
    }

    fn make_due(&self, job: &Schedule) {
        self.db
            .execute("UPDATE scheduled_work SET slot=slot-7200000", [])
            .unwrap();
        self.db
            .execute(
                "UPDATE bot_schedules SET next_ms=1000 WHERE id=?",
                [job.id.to_string()],
            )
            .unwrap();
    }

    fn scheduler(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
        command
            .args(["scheduler", "--once"])
            .env("RUCA_HOME", self.root.join("profile"))
            .env("PATH", &self.path)
            .env("TEST_ROOT", &self.root);
        command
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

    /// One run that ends well. Returns its terminal.
    fn complete(&self, job: &Schedule) -> Uuid {
        assert!(self.dispatch(job));
        self.finish(job)
    }

    fn finish(&self, job: &Schedule) -> Uuid {
        let session = self.latest(job).session.unwrap();
        wait("the prompt is sent", || self.followed(session).2);
        self.say(job, "working");
        self.until(job, "running");
        self.say(job, "done");
        self.until(job, "completed").session.unwrap()
    }

    /// Tells the agent of a terminal what to report, and waits until its worker heard it.
    fn tell(&self, session: Uuid, word: &str, state: Option<&str>) {
        fs::write(self.word(session), word).unwrap();
        wait(word, || {
            !self.word(session).exists() && self.followed(session).0.as_deref() == state
        });
    }

    /// What the agent of the terminal said last, whether the user typed since, and whether the
    /// prompt of its run was sent.
    fn followed(&self, session: Uuid) -> (Option<String>, bool, bool) {
        let file = self
            .root
            .join(format!("profile/sessions/{session}/session.sqlite3"));
        let db = rusqlite::Connection::open(file).unwrap();
        db.busy_timeout(Duration::from_secs(10)).unwrap();
        db.query_row(
            "SELECT state,keys,entered IS NOT NULL FROM followed_agent",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    }

    fn type_in(&self, session: Uuid, text: &str) {
        let before = self.typed(session);
        self.store
            .open(session)
            .unwrap()
            .send(text.as_bytes())
            .unwrap();
        wait("typed", || self.typed(session) == format!("{before}{text}"));
    }

    fn typed(&self, session: Uuid) -> String {
        fs::read_to_string(self.root.join(format!("typed-{session}"))).unwrap_or_default()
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
fn a_terminal_is_refused_where_nobody_would_hear_that_the_agent_is_done() -> io::Result<()> {
    let f = fixture()?;
    let refused = |provider, options| f.save(provider, options).unwrap_err().to_string();
    for provider in [Provider::Gemini, Provider::Copilot] {
        assert!(refused(provider, terminal()).contains("only with"));
    }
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
fn a_run_goes_on_in_the_idle_terminal_of_the_last_one() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, reuse())?;
    let session = f.complete(&job);
    assert_eq!(f.typed(session), "");
    // The window that shows it gets the focus and the pointer.
    f.type_in(session, "\x1b[I\x1b[<35;4;5M");
    assert!(f.dispatch(&job));
    let sent = pasted();
    wait("the prompt", || f.typed(session).ends_with(&sent));
    // The end of the first run is not the end of this one.
    std::thread::sleep(Duration::from_secs(1));
    let runs = f.runs(&job);
    assert_eq!((runs.len(), runs[0].session), (2, Some(session)));
    assert_eq!(runs[0].state, "starting");
    f.say(&job, "waiting");
    f.until(&job, "waiting");
    assert_eq!(f.chats.waiting_runs()?.len(), 1);
    assert_eq!(f.runs(&job)[1].state, "completed");
    // The user answers, and the agent goes on.
    f.type_in(session, "1");
    assert_eq!(f.finish(&job), session);

    // The user's own turn is no run's, and the next run waits for no word about it.
    f.type_in(session, "look\r");
    f.tell(session, "working", Some("working"));
    f.tell(session, "StopFailure", Some("done"));
    assert!(f.runs(&job).iter().all(|run| run.state == "completed"));
    assert!(f.dispatch(&job));
    wait("the prompt", || {
        f.typed(session).matches(&sent).count() == 2
    });
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(f.latest(&job).state, "starting");
    // A turn that is over before anybody looked.
    f.say(&job, "done");
    f.until(&job, "completed");
    assert!(f.runs(&job).iter().all(|run| run.session == Some(session)));
    assert_eq!(f.store.list()?.len(), 1);
    assert_eq!(
        fs::read_to_string(f.root.join("starts"))?.lines().count(),
        1
    );

    // It is the newest run's terminal, however old the first run is.
    for _ in 0..2 {
        assert_eq!(f.complete(&job), session);
    }
    f.age("finished", 11 * 60 * 1000);
    f.db.execute("UPDATE bot_schedules SET enabled=0", [])
        .unwrap();
    f.chats.dispatch_due(&f.root)?;
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(f.state(session), State::Running);
    Ok(())
}

#[test]
fn a_busy_agent_gets_neither_the_prompt_nor_a_second_agent_beside_it() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, reuse())?;
    let session = f.complete(&job);
    f.type_in(session, "look\r");
    for (word, runs) in [("working", 2), ("waiting", 3)] {
        f.tell(session, word, Some(word));
        assert!(!f.dispatch(&job));
        let run = f.latest(&job);
        assert_eq!((run.state.as_str(), run.session), ("skipped_missed", None));
        assert!(run.error.unwrap().starts_with("Session busy."));
        assert_eq!(f.runs(&job).len(), runs);
    }
    assert_eq!(f.typed(session), "look\r");
    assert_eq!(f.store.list()?.len(), 1);
    // Idle again, it takes the next run.
    f.tell(session, "working", Some("working"));
    f.tell(session, "done", Some("done"));
    assert!(f.dispatch(&job));
    wait("the prompt", || f.typed(session).ends_with(&pasted()));
    assert_eq!(f.latest(&job).session, Some(session));
    Ok(())
}

#[test]
fn a_run_starts_fresh_where_the_agent_may_not_be_at_its_prompt() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, reuse())?;
    let mut session = f.complete(&job);
    let mut fresh = |why: &str, typed: &str| {
        let next = f.complete(&job);
        assert_ne!(next, session, "{why}");
        assert_eq!(f.typed(session), typed, "{why}");
        session = next;
        next
    };
    let first = f.latest(&job).session.unwrap();
    f.type_in(first, "not sent");
    let next = fresh("typed and not sent", "not sent");
    // A command can have opened a menu.
    f.type_in(next, "/model\r");
    let next = fresh("a command", "/model\r");
    // Interrupted, which no hook tells.
    f.tell(next, "working", Some("working"));
    f.type_in(next, "\x1b[27u");
    let next = fresh("interrupted", "\x1b[27u");
    // Written before the agent asked something, where the Enter was the answer.
    f.tell(next, "working", Some("working"));
    f.type_in(next, "draft");
    f.tell(next, "waiting", Some("waiting"));
    f.type_in(next, "\r");
    f.tell(next, "working", Some("working"));
    f.tell(next, "done", Some("done"));
    let next = fresh("a draft from before a question", "draft\r");
    fs::write(f.word(next), "dialog")?;
    wait("the dialog", || !f.word(next).exists());
    std::thread::sleep(Duration::from_secs(1));
    let next = fresh("no paste", "");
    f.tell(next, "gone", None);
    let next = fresh("the agent left", "");
    f.store.open(next)?.stop()?;
    wait("the terminal ends", || f.state(next) == State::Stopped);
    fresh("the terminal is gone", "");
    Ok(())
}

#[test]
fn another_agent_folder_or_a_shell_command_starts_fresh() -> io::Result<()> {
    let f = fixture()?;
    let mut job = f.save(Provider::Claude, reuse())?;
    let first = f.complete(&job);
    let other = f.root.join("other");
    fs::create_dir(&other)?;
    let mut change = |cwd: &PathBuf, provider, prompt| -> io::Result<Schedule> {
        job = f.chats.schedule_by_id(job.id)?;
        job = f.chats.save_schedule(
            Save::Edit(&job),
            Target::Workspace { cwd, provider },
            "Audit",
            prompt,
            Timing::Interval(3600),
            Some(reuse()),
        )?;
        Ok(job.clone())
    };
    let moved = change(&other, Provider::Claude, PROMPT)?;
    let second = f.complete(&moved);
    assert_ne!(second, first);
    let codex = change(&other, Provider::Codex, PROMPT)?;
    assert!(f.dispatch(&codex));
    let third = f.until(&codex, "failed").session.unwrap();
    assert_ne!(third, second);
    // Back at the first agent, its terminal is still there.
    let back = change(&other, Provider::Claude, PROMPT)?;
    assert_eq!(f.complete(&back), second);
    assert_eq!(f.typed(second), pasted());
    // A paste would leave the first character out.
    let shell = change(&other, Provider::Claude, "\u{1}!touch made")?;
    assert_ne!(f.complete(&shell), second);
    // The folder was replaced by another of its name.
    let last = change(&other, Provider::Claude, PROMPT)?;
    let before = f.complete(&last);
    fs::rename(&other, f.root.join("old"))?;
    fs::create_dir(&other)?;
    assert_ne!(f.complete(&last), before);
    assert_eq!(f.typed(first), "");
    Ok(())
}

#[test]
fn an_unreadable_terminal_does_not_stop_the_automation() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, reuse())?;
    let older = f.complete(&job);
    f.type_in(older, "x");
    let bad = f.complete(&job);
    f.type_in(older, "\r");
    f.tell(older, "working", Some("working"));
    f.tell(older, "done", Some("done"));
    f.store.open(bad)?.stop()?;
    wait("the terminal ends", || f.state(bad) == State::Stopped);
    let file = f
        .root
        .join(format!("profile/sessions/{bad}/session.sqlite3"));
    fs::write(
        &file,
        b"not a database, and long enough to say so".repeat(100),
    )?;
    // Its agent may still work, for all anybody knows.
    let next = f.complete(&job);
    assert!(next != bad && next != older);
    assert_eq!(f.complete(&job), next);
    Ok(())
}

#[test]
fn runs_that_opened_no_terminal_do_not_close_the_last_one() -> io::Result<()> {
    let f = fixture()?;
    let mut job = f.save(Provider::Claude, reuse())?;
    let session = f.complete(&job);
    let precheck = Precheck {
        command: "exit 1".into(),
        timeout_seconds: 60,
    };
    let options = Options {
        precheck: Some(precheck),
        ..reuse()
    };
    job = f.chats.set_schedule_options(job.id, &options)?;
    for runs in 2..=4 {
        f.dispatch(&job);
        assert_eq!(f.runs(&job).len(), runs);
        assert_eq!(f.latest(&job).state, "skipped_precheck");
    }
    f.age("finished", 11 * 60 * 1000);
    f.chats.dispatch_due(&f.root)?;
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(f.state(session), State::Running);
    job = f.chats.set_schedule_options(job.id, &reuse())?;
    assert_eq!(f.complete(&job), session);
    Ok(())
}

#[test]
fn two_schedulers_send_a_prompt_once_and_a_crash_never_sends_it_again() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, reuse())?;
    let session = f.complete(&job);
    f.make_due(&job);
    let schedulers: Vec<_> = (0..3).map(|_| f.scheduler().spawn().unwrap()).collect();
    for mut scheduler in schedulers {
        assert!(scheduler.wait()?.success());
    }
    wait("the prompt", || f.typed(session) == pasted());
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(f.typed(session), pasted());
    let run = f.latest(&job);
    assert_eq!((f.runs(&job).len(), run.session), (2, Some(session)));
    f.finish(&job);
    // Ruca ended after it chose the terminal and before it sent the prompt.
    f.complete(&job);
    let run = f.latest(&job).id.to_string();
    let file = f
        .root
        .join(format!("profile/sessions/{session}/session.sqlite3"));
    rusqlite::Connection::open(file)
        .unwrap()
        .execute("UPDATE followed_agent SET run='earlier'", [])
        .unwrap();
    f.db.execute(
        "UPDATE schedule_terminal_runs SET state='starting',finished=NULL WHERE run=?",
        [run],
    )
    .unwrap();
    assert_eq!(f.latest(&job).state, "starting");
    f.age("started", 2 * 60 * 1000);
    let run = f.latest(&job);
    assert_eq!(run.state, "interrupted");
    assert!(run.error.unwrap().contains("before the prompt"));
    f.chats.dispatch_checked(&f.root)?;
    assert_eq!(f.typed(session), pasted().repeat(2));
    Ok(())
}

#[test]
fn a_table_that_allowed_one_run_for_each_terminal_keeps_its_runs() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, reuse())?;
    let session = f.complete(&job);
    f.db.execute_batch(
        "DROP VIEW ended_unstarted_runs;
         CREATE TABLE kept AS SELECT * FROM schedule_terminal_runs;
         DROP TABLE schedule_terminal_runs;
         CREATE TABLE schedule_terminal_runs(
            run TEXT PRIMARY KEY, session TEXT UNIQUE, state TEXT, started INTEGER,
            finished INTEGER, error TEXT, closed INTEGER NOT NULL DEFAULT 0);
         INSERT INTO schedule_terminal_runs SELECT * FROM kept; DROP TABLE kept;
         CREATE VIEW ended_unstarted_runs AS SELECT run AS chat FROM schedule_terminal_runs;",
    )
    .unwrap();
    f.store.chats()?;
    assert_eq!(f.latest(&job).session, Some(session));
    assert_eq!(f.complete(&job), session);
    assert_eq!(f.runs(&job).len(), 2);
    assert!(f.chats.list()?.is_empty());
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
