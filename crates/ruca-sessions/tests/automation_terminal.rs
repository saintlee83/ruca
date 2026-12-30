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
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

#[path = "fixtures/program.rs"]
mod program;

const PROMPT: &str = "- Audit \"it\" $(touch made) `touch made`; it's fine\n두 번째";

/// `say-SESSION` holds a word to report with the hooks' script, or `exit N`, and `dialog` shows
/// something that takes no paste. What is typed lands in `typed-SESSION`.
/// Publish the argument list as a unit so even a fast reader sees all the words.
const CLAUDE: &str = r#"#!/bin/sh
echo started >>"$TEST_ROOT/starts"
echo "$PPID" >"$TEST_ROOT/worker-$RUCA_TERMINAL_HANDLE"
args=$TEST_ROOT/args-$RUCA_TERMINAL_HANDLE.next
for arg in "$@"; do printf '%s\0' "$arg"; done >"$args"
/bin/mv -f "$args" "$TEST_ROOT/args"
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
      exit*) exit "${word#exit }" ;;
      StopFailure) word=done; json='{"hook_event_name":"StopFailure"}' ;;
      *) json='{}' ;;
    esac
    echo "$json" | /bin/sh "$RUCA_HOME/agent-hooks/status.sh" claude "$word" "$$"
  fi
  sleep 0.05
done
"#;

/// Before its own words, a Claude that it started ends.
const CODEX: &str = r#"#!/bin/sh
printf '\033]7501;state=idle:app=codex\033\\\033]7501;state=working:app=codex\033\\'
umask 077
printf 'done %s claude\n' "$$" >"$RUCA_HOME/sessions/$RUCA_TERMINAL_HANDLE/agent-report"
until [ -e "$TEST_ROOT/go" ]; do sleep 0.05; done
printf '\033]7501;state=error:app=codex\033\\\033]7501;state=done:app=codex\033\\'
sleep 60
"#;

/// Says which one it is, and at once that it is done, as its plugin does.
const OPENCODE: &str = r#"#!/bin/sh
umask 077
args=$TEST_ROOT/args-$RUCA_TERMINAL_HANDLE.next
{ printf '%s\0' "${0##*/}"; for arg in "$@"; do printf '%s\0' "$arg"; done; } >"$args"
/bin/mv -f "$args" "$TEST_ROOT/args"
printf 'done %s opencode\n' "$$" >"$RUCA_HOME/sessions/$RUCA_TERMINAL_HANDLE/agent-report"
sleep 60
"#;

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
    path: OsString,
    /// How long an end has to stand.
    hold: &'static str,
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
        program::executable(bin.join(name))?;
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
        hold: "200",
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
            .env("TEST_ROOT", &self.root)
            .env("RUCA_TEST_RUN_END_MS", self.hold);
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
        self.publish(self.latest(job).session.unwrap(), word)
            .unwrap();
    }

    // The stand-in reads and removes the file as soon as the name exists.
    // Publish a complete word even if the reader runs between open and write.
    fn publish(&self, session: Uuid, word: &str) -> io::Result<()> {
        let next = self.root.join(format!("next-{session}"));
        fs::write(&next, word)?;
        fs::rename(next, self.word(session))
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
        self.publish(session, word).unwrap();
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

    /// A run that is done and left its terminal open.
    fn finished(&self, job: &Schedule) -> Uuid {
        assert!(self.dispatch(job), "{:?}", self.latest(job).error);
        self.say(job, "working");
        self.until(job, "running");
        self.say(job, "done");
        self.until(job, "completed").session.unwrap()
    }

    /// What its hooks last said, from the file they write.
    fn heard(&self, session: Uuid, word: &str) {
        let file = format!("profile/sessions/{session}/agent-report");
        wait(word, || {
            fs::read_to_string(self.root.join(&file)).is_ok_and(|said| said.starts_with(word))
        });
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
    let session = f.until(&job, "running").session.unwrap();
    f.heard(session, "done");
    // Time for a wrong end to be kept.
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(f.latest(&job).state, "running");
    fs::write(f.root.join("go"), "")?;
    f.until(&job, "failed");
    Ok(())
}

#[test]
fn a_run_that_goes_on_after_its_end_has_not_ended() -> io::Result<()> {
    let mut f = fixture()?;
    f.hold = "600000";
    let job = f.save(Provider::Claude, terminal())?;
    assert!(f.dispatch(&job));
    f.say(&job, "working");
    let session = f.until(&job, "running").session.unwrap();
    // A Stop hook of the user's sends it back to work.
    f.say(&job, "done");
    f.heard(session, "done");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(f.latest(&job).state, "running");
    f.say(&job, "waiting");
    f.until(&job, "waiting");
    f.say(&job, "done");
    f.until(&job, "running");
    // Nothing can follow once the terminal is gone.
    f.store.open(session)?.stop()?;
    f.until(&job, "completed");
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
        program::executable(bin.join(name))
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
    let working = run.session.unwrap();
    // One that never started is closed, unless the user has looked at it.
    let silent = || {
        assert!(f.dispatch(&job));
        let session = f.latest(&job).session.unwrap();
        wait("the agent starts", || f.state(session) == State::Running);
        session
    };
    let viewed = silent();
    f.store.open(viewed)?.resize(30, 90)?;
    f.age("started", 6 * 60 * 60 * 1000);
    assert!(f.latest(&job).error.unwrap().contains("still be running"));
    let unseen = silent();
    f.age("started", 6 * 60 * 60 * 1000);
    let run = f.latest(&job);
    assert_eq!(run.state, "interrupted");
    assert!(run.error.unwrap().contains("Ruca closed it"));
    wait("it closes", || f.state(unseen) == State::Stopped);
    for kept in [working, viewed] {
        assert_eq!(f.state(kept), State::Running);
    }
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
fn older_finished_terminals_nobody_used_are_closed() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, terminal())?;
    let mut sessions: Vec<_> = (0..8).map(|_| f.finished(&job)).collect();
    sessions.reverse();
    // The newest are those claimed last, also where a clock that ran ahead was set back.
    let slots = "UPDATE scheduled_work SET slot=4000000000000-slot";
    f.db.execute(slots, []).unwrap();
    let role = Role {
        name: "Review".into(),
        purpose: "Review".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let bot = f.chats.register_bot(&f.project, Provider::Claude, role)?;
    f.chats.save_prompt(bot, "Review", "Review")?;
    let on = "github.pr_opened";
    let trigger = f
        .chats
        .register_event_trigger(bot, "Review", on, None, true)?;
    let close = || {
        f.db.execute("UPDATE bot_schedules SET enabled=0", [])
            .unwrap();
        f.chats.dispatch_due(&f.root).map(drop)
    };
    close()?;
    assert!(sessions.iter().all(|id| f.state(*id) == State::Running));
    let [.., closed, gone, busy, typed, viewed] = sessions[..] else {
        unreachable!()
    };
    f.store.open(viewed)?.resize(30, 90)?;
    // From the command line, another device or a chat, with no window.
    f.store.open(typed)?.send(b"go on\n")?;
    // What it left in the background has ended, and it goes on by itself.
    f.publish(busy, "working")?;
    f.heard(busy, "working");
    f.store.open(gone)?.stop()?;
    let folder = f.root.join(format!("profile/sessions/{gone}"));
    // Its worker still writes the end into the record.
    wait("its worker ends", || {
        fs::File::open(folder.join("owner.lock")).is_ok_and(|owner| owner.try_lock().is_ok())
    });
    // Left behind, it would repair the record.
    let _ = fs::remove_file(folder.join("session.sqlite3-wal"));
    fs::write(
        folder.join("session.sqlite3"),
        b"not a database, and long enough to say so".repeat(100),
    )?;
    f.age("finished", 11 * 60 * 1000);
    f.chats
        .accept_event(trigger, "github", "pr_opened", "A", None, None)?;
    let pending = || {
        f.db.query_row("SELECT count(*) FROM bot_event_queue", [], |r| {
            r.get::<_, u32>(0)
        })
        .unwrap()
    };
    assert_eq!(pending(), 1);
    // The one that cannot be read holds nothing else back. Whether the event counts as begun
    // depends on the agents this computer has.
    let _ = close();
    assert_eq!(pending(), 0);
    wait("the older one closes", || f.state(closed) == State::Stopped);
    // With nothing begun it is told, once.
    let again = || {
        let sql = "UPDATE schedule_terminal_runs SET closed=0 WHERE session=?";
        f.db.execute(sql, [gone.to_string()]).unwrap();
    };
    again();
    let error = close().unwrap_err().to_string();
    assert!(error.contains("not a database"), "{error}");
    close()?;
    // Time for one that was stopped by mistake to end.
    std::thread::sleep(Duration::from_secs(1));
    for kept in [sessions[0], sessions[1], sessions[2], busy, typed, viewed] {
        assert_eq!(f.state(kept), State::Running, "{kept}");
    }
    let runs = f.runs(&job);
    assert!(runs.iter().all(|run| run.state == "completed"));
    // Done again, it is closed as well, once its worker heard that too.
    f.publish(busy, "done")?;
    f.heard(busy, "done");
    wait("it closes", || {
        close().unwrap();
        f.state(busy) == State::Stopped
    });
    // Nor does it hide what the same pass began.
    again();
    f.db.execute(slots, []).unwrap();
    f.db.execute(
        "UPDATE bot_schedules SET enabled=1 WHERE id=?",
        [job.id.to_string()],
    )
    .unwrap();
    assert!(f.dispatch(&job));
    assert_eq!(f.runs(&job).len(), 9);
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
    let finished = |job| f.finished(job);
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
    f.store.open(last)?.send(b"go on\n")?;
    refused();
    // The user's own start is refused like a run's.
    assert!(f.store.start(&f.project, &argv, worker).is_err());
    Ok(())
}

/// The worker of a session, which does nothing until this is dropped.
struct Stuck(i32);

impl Drop for Stuck {
    fn drop(&mut self) {
        // SAFETY: the test's own worker, which has not been waited for.
        unsafe { libc::kill(self.0, libc::SIGCONT) };
    }
}

#[test]
fn a_run_that_waits_for_room_gives_up_when_its_scheduler_is_closed() -> io::Result<()> {
    gives_up_when_closed(terminal())
}

#[test]
fn a_run_in_a_chat_gives_up_for_room_like_one_in_a_terminal() -> io::Result<()> {
    gives_up_when_closed(Options::default())
}

fn gives_up_when_closed(options: Options) -> io::Result<()> {
    let f = fixture()?;
    let left = f.finished(&f.save(Provider::Claude, terminal())?);
    let job = f.save(Provider::Claude, options)?;
    f.store.capacity(Some(Some(1)))?;
    let worker = fs::read_to_string(f.root.join(format!("worker-{left}")))?;
    let stuck = Stuck(worker.trim().parse().unwrap());
    assert!(stuck.0 > 1);
    // SAFETY: as above.
    assert_eq!(unsafe { libc::kill(stuck.0, libc::SIGSTOP) }, 0);
    f.make_due(&job);
    let mut scheduler = f.scheduler().spawn()?;
    let stop = || {
        let session = f
            .root
            .join(format!("profile/sessions/{left}/session.sqlite3"));
        let db = rusqlite::Connection::open(session).unwrap();
        db.busy_timeout(Duration::from_secs(10)).unwrap();
        db.query_row("SELECT stop FROM session", [], |r| r.get::<_, bool>(0))
            .unwrap()
    };
    wait("the finished terminal is asked to end", stop);
    let closed = Instant::now();
    // SAFETY: the test's own child, which has not been waited for.
    unsafe { libc::kill(scheduler.id() as i32, libc::SIGTERM) };
    scheduler.wait()?;
    // Without the signal it would have waited for 10 seconds.
    assert!(closed.elapsed() < Duration::from_secs(8));
    let run = f.latest(&job);
    assert_eq!(run.state, "interrupted");
    assert!(run.error.unwrap().contains("waited for room"));
    // Nor does it look like a crash.
    assert_eq!(f.chats.scheduler_status()?, None);
    drop(stuck);
    f.store
        .open(left)?
        .wait_stopped(Instant::now() + Duration::from_secs(20))
}

#[test]
fn starts_at_once_each_get_the_room_of_a_finished_run() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, terminal())?;
    let left: Vec<_> = (0..3).map(|_| f.finished(&job)).collect();
    f.store.capacity(Some(Some(3)))?;
    // It goes on by itself, so only two can go.
    f.publish(left[0], "working")?;
    f.heard(left[0], "working");
    let start = || {
        let argv = ["/bin/sleep".into(), "600".into()];
        let worker = env!("CARGO_BIN_EXE_ruca-session").as_ref();
        let store = Store::at(&f.root.join("profile"))?;
        Ok::<_, io::Error>(store.start(&f.project, &argv, worker)?.id())
    };
    let gate = std::sync::Barrier::new(2);
    let started = std::thread::scope(|scope| {
        let one = || {
            gate.wait();
            start()
        };
        let both = [scope.spawn(one), scope.spawn(one)];
        both.map(|one| one.join().unwrap())
    });
    for session in started {
        assert_eq!(f.state(session?), State::Running);
    }
    assert_eq!(f.state(left[0]), State::Running);
    for closed in &left[1..] {
        assert_eq!(f.state(*closed), State::Stopped);
    }
    assert!(start().unwrap_err().to_string().contains("capacity"));
    Ok(())
}

#[test]
fn a_terminal_is_refused_where_nobody_would_hear_that_the_agent_is_done() -> io::Result<()> {
    let f = fixture()?;
    let unavailable = |provider| agent_report::unavailable(&f.root.join("profile"), provider);
    for provider in [Provider::Gemini, Provider::Copilot] {
        assert!(unavailable(provider).is_none());
    }
    // Turned off after it was saved: the run says so and no agent starts.
    let job = f.save(Provider::Claude, terminal())?;
    agent_report::set_script(&f.root.join("profile"), false)?;
    assert!(unavailable(Provider::Codex).is_none());
    assert!(unavailable(Provider::OpenCode).is_some());
    assert!(unavailable(Provider::Gemini).is_some());
    assert!(unavailable(Provider::Copilot).is_some());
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
fn a_run_goes_on_in_the_newest_terminal_also_after_the_clock_went_back() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, terminal())?;
    let old = f.complete(&job);
    f.db.execute("UPDATE scheduled_work SET slot=slot+172800000", [])
        .unwrap();
    let new = f.complete(&job);
    assert_ne!(old, new);
    f.chats.set_schedule_options(job.id, &reuse())?;
    assert_eq!(f.complete(&job), new);
    Ok(())
}

#[test]
fn a_reused_terminal_counts_once_and_stays_unused() -> io::Result<()> {
    let f = fixture()?;
    let mut job = f.save(Provider::Claude, reuse())?;
    let session = f.complete(&job);
    for _ in 0..3 {
        assert_eq!(f.complete(&job), session);
    }
    let close = || {
        f.age("finished", 11 * 60 * 1000);
        f.db.execute("UPDATE bot_schedules SET enabled=0", [])
            .unwrap();
        f.chats.dispatch_due(&f.root).unwrap();
        f.db.execute("UPDATE bot_schedules SET enabled=1", [])
            .unwrap();
        // Time for one that was stopped by mistake to end.
        std::thread::sleep(Duration::from_secs(1));
    };
    job = f.chats.set_schedule_options(job.id, &terminal())?;
    let newer = [f.complete(&job), f.complete(&job)];
    close();
    assert_eq!(f.state(session), State::Running);
    let last = f.complete(&job);
    // Codex says it only in the terminal.
    let says = |state: &str| {
        let file = format!("profile/sessions/{session}/session.sqlite3");
        rusqlite::Connection::open(f.root.join(file))
            .unwrap()
            .execute("UPDATE followed_agent SET state=?", [state])
            .unwrap();
    };
    says("working");
    close();
    assert_eq!(f.state(session), State::Running);
    says("done");
    close();
    wait("it closes", || f.state(session) == State::Stopped);
    for kept in [newer[0], newer[1], last] {
        assert_eq!(f.state(kept), State::Running);
    }
    Ok(())
}

#[test]
fn a_full_terminal_limit_never_closes_a_reused_terminal_at_work() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, reuse())?;
    let argv = ["/bin/sleep".into(), "600".into()];
    let worker = env!("CARGO_BIN_EXE_ruca-session").as_ref();
    let start = || f.store.start(&f.project, &argv, worker);
    let own = start()?.id();
    let session = f.complete(&job);
    assert_eq!(f.complete(&job), session);
    f.store.capacity(Some(Some(2)))?;
    let refused = |why: &str| {
        let error = start().err().expect(why).to_string();
        assert!(error.contains("capacity"), "{why}: {error}");
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(f.state(session), State::Running, "{why}");
    };
    assert!(f.dispatch(&job));
    assert_eq!(f.latest(&job).state, "starting");
    refused("starting");
    wait("the prompt is sent", || f.followed(session).2);
    f.say(&job, "working");
    f.until(&job, "running");
    refused("running");
    f.say(&job, "waiting");
    f.until(&job, "waiting");
    refused("waiting");
    f.say(&job, "done");
    f.until(&job, "completed");
    // Its three runs do not make the room of three terminals.
    f.store.capacity(Some(Some(1)))?;
    refused("one is not enough");
    f.store.capacity(Some(Some(2)))?;
    let next = start()?.id();
    assert_eq!(f.state(session), State::Stopped);
    for kept in [own, next] {
        assert_eq!(f.state(kept), State::Running);
    }
    Ok(())
}

#[test]
fn a_reused_terminal_that_stays_silent_is_closed() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, reuse())?;
    let session = f.complete(&job);
    assert!(f.dispatch(&job));
    wait("the prompt is sent", || f.followed(session).2);
    f.age("started", 6 * 60 * 60 * 1000);
    let runs = f.runs(&job);
    assert_eq!(
        (runs[0].session, runs[0].state.as_str()),
        (Some(session), "interrupted")
    );
    assert!(runs[0].error.as_ref().unwrap().contains("Ruca closed it"));
    assert_eq!(runs[1].state, "completed");
    wait("it closes", || f.state(session) == State::Stopped);
    Ok(())
}

#[test]
fn the_terminal_of_a_run_outlives_a_full_disk() -> io::Result<()> {
    let f = fixture()?;
    let job = f.save(Provider::Claude, reuse())?;
    let session = f.complete(&job);
    let file = format!("profile/sessions/{session}/session.sqlite3");
    let db = rusqlite::Connection::open(f.root.join(file)).unwrap();
    db.busy_timeout(Duration::from_secs(20)).unwrap();
    let full = |column: &str, when: &str| {
        db.execute_batch(&format!(
            "CREATE TRIGGER full BEFORE UPDATE OF {column} ON followed_agent WHEN {when}
             BEGIN SELECT RAISE(ABORT,'database or disk is full'); END"
        ))
        .unwrap();
    };
    // The Enter of a prompt goes once it can be noted, and the run ends as any other.
    full("entered", "NEW.entered IS NOT NULL");
    assert!(f.dispatch(&job));
    let sent = pasted();
    let text = sent.trim_end_matches('\r');
    wait("the prompt", || f.typed(session) == text);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(f.typed(session), text);
    assert_eq!(f.state(session), State::Running);
    db.execute_batch("DROP TRIGGER full").unwrap();
    wait("its Enter", || f.typed(session) == sent);
    assert_eq!(f.finish(&job), session);

    // What the user types arrives at once, and is noted later.
    full("line", "1");
    f.type_in(session, "not");
    f.type_in(session, " sent");
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(f.typed(session), format!("{sent}not sent"));
    assert_eq!(f.state(session), State::Running);
    assert!(!f.followed(session).1);
    db.execute_batch("DROP TRIGGER full").unwrap();
    wait("the note", || f.followed(session).1);
    assert_ne!(f.complete(&job), session);
    assert_eq!(f.typed(session), format!("{sent}not sent"));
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
    f.publish(next, "dialog")?;
    wait("the dialog", || !f.word(next).exists());
    std::thread::sleep(Duration::from_secs(1));
    let next = fresh("no paste", "");
    f.store.open(next)?.stop()?;
    wait("the terminal ends", || f.state(next) == State::Stopped);
    fresh("the terminal is gone", "");
    Ok(())
}

#[test]
fn codex_goes_on_only_while_it_says_that_it_is_there() -> io::Result<()> {
    let f = fixture()?;
    let text = r#"#!/bin/sh
stty raw -echo
turn() { printf '\033]7501;state=working:app=codex\033\\\033]7501;state=done:app=codex\033\\'; }
printf '\033[?2004h'
turn
while sleep 0.05; do
  if [ -e "$TEST_ROOT/turn" ]; then rm "$TEST_ROOT/turn"; turn; fi
  if [ -e "$TEST_ROOT/leave" ]; then rm "$TEST_ROOT/leave"; printf '\033]7501;state=clear\033\\'; fi
done
"#;
    fs::write(f.root.join("bin/codex"), text)?;
    let job = f.save(Provider::Codex, reuse())?;
    assert!(f.dispatch(&job));
    let session = f.until(&job, "completed").session.unwrap();
    assert!(f.dispatch(&job));
    assert_eq!(f.latest(&job).session, Some(session));
    wait("the prompt is sent", || f.followed(session).2);
    fs::write(f.root.join("turn"), "")?;
    f.until(&job, "completed");
    fs::write(f.root.join("leave"), "")?;
    wait("it left", || f.followed(session).0.is_none());
    assert!(f.dispatch(&job));
    assert_ne!(f.until(&job, "completed").session, Some(session));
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
    fs::write(f.root.join("go"), "")?;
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
    let folder = f.root.join(format!("profile/sessions/{bad}"));
    let broken = folder.join("broken");
    fs::write(
        &broken,
        b"not a database, and long enough to say so".repeat(100),
    )?;
    // A new file: the worker can still be closing the old one, which writes its pages back.
    fs::rename(broken, folder.join("session.sqlite3"))?;
    for left in ["session.sqlite3-wal", "session.sqlite3-shm"] {
        let _ = fs::remove_file(folder.join(left));
    }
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

#[test]
fn gemini_and_copilot_report_terminal_runs_through_their_hooks() -> io::Result<()> {
    for (provider, name, flag) in [
        (Provider::Gemini, "gemini", "--prompt-interactive"),
        (Provider::Copilot, "copilot", "-i"),
    ] {
        let mut f = fixture()?;
        let bin = f.root.join("bin");
        f.path = std::env::join_paths([bin.clone(), "/usr/bin".into(), "/bin".into()]).unwrap();
        let program = CLAUDE
            .replace("status.sh\" claude", &format!("status.sh\" {name}"))
            .replace(
                "*) json='{}'",
                "*) json='{\"notification_type\":\"permission_prompt\"}'",
            );
        fs::write(bin.join(name), program)?;
        program::executable(bin.join(name))?;
        let job = f.save(provider, reuse())?;
        assert!(f.dispatch(&job), "{:?}", f.latest(&job).error);
        let first = f.latest(&job).session.unwrap();
        wait("arguments", || f.root.join("args").exists());
        let args = fs::read_to_string(f.root.join("args"))?;
        assert_eq!(args, format!("{flag}\0 {PROMPT}\0"));
        f.say(&job, "working");
        f.until(&job, "running");
        f.say(&job, "waiting");
        assert_eq!(f.until(&job, "waiting").session, Some(first));
        assert!(!f.root.join("made").exists());
        f.say(&job, "done");
        f.until(&job, "completed");
        assert!(f.dispatch(&job));
        wait("a pasted prompt", || f.typed(first).ends_with(&pasted()));
        assert_eq!(f.finish(&job), first);
    }
    Ok(())
}

#[test]
fn a_bot_lends_only_the_reviewed_role_to_its_terminal() -> io::Result<()> {
    let f = fixture()?;
    let role = Role {
        name: "Inspector".into(),
        purpose: "Inspect this repository".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let id = f
        .chats
        .register_bot(&f.project, Provider::Claude, role.clone())?;
    f.chats.edit_memory(id, None, Some("Private notes"), None)?;
    let save = |action: Save<'_>, prompt: &str| {
        let bot = BotTarget::capture(&f.chats.bot(id)?)?;
        f.chats.save_schedule(
            action,
            Target::Bot(&bot),
            "Audit",
            prompt,
            Timing::Interval(3600),
            Some(terminal()),
        )
    };
    let create = || Save::Create { enabled: true };
    assert!(save(create(), "api_key=private").is_err());
    let job = save(create(), "Check the build")?;
    let _ = f.finished(&job);
    let args = fs::read_to_string(f.root.join("args"))?;
    assert!(args.contains("Inspect this repository"));
    assert!(args.contains("Check the build"));
    assert!(!args.contains("Private notes"));
    let changed = Role {
        purpose: "Read the report".into(),
        ..role.clone()
    };
    f.chats.update_bot_role(id, &role.revision()?, changed)?;
    assert!(!f.dispatch(&job));
    assert!(f.latest(&job).error.unwrap().contains("bot role changed"));
    let edited = save(Save::Edit(&job), "Check the build")?;
    assert_ne!(f.finished(&edited), Uuid::nil());
    assert!(fs::read_to_string(f.root.join("args"))?.contains("Read the report"));
    let confirmed =
        f.db.query_row("SELECT count(*) FROM schedule_terminal_roles", [], |row| {
            row.get::<_, u32>(0)
        })
        .unwrap();
    assert_eq!(confirmed, 1);
    f.chats.delete_reviewed_schedule(&edited)?;
    let left =
        f.db.query_row("SELECT count(*) FROM schedule_terminal_roles", [], |row| {
            row.get::<_, u32>(0)
        })
        .unwrap();
    assert_eq!(left, 0);
    Ok(())
}
