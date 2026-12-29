//! The process that runs one precheck or setup script. It keeps the time limit itself, so the
//! limit also holds after the scheduler or the app that started it is gone.
use super::*;
use std::{
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const WORKER: &str = "--ruca-precheck-worker";
/// Orca's limit for each stream. Its end is kept.
const OUTPUT_CHARS: usize = 4000;
const OUTPUT_BYTES: usize = OUTPUT_CHARS * 4;

#[derive(Debug, Default)]
pub(super) struct Finished {
    /// Why no agent starts, or nothing when it may.
    pub(super) problem: Option<String>,
    pub(super) stdout: String,
    pub(super) stderr: String,
}

impl Finished {
    /// The command did not run.
    pub(super) fn without(why: &str) -> Self {
        Self {
            problem: Some(why.to_owned()),
            ..Default::default()
        }
    }
}

/// What a command printed, errors first as in Orca.
pub(super) fn shown(output: [Option<String>; 2]) -> Option<String> {
    let text: Vec<_> = output
        .iter()
        .flatten()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .collect();
    (!text.is_empty()).then(|| text.join("\n\n"))
}

pub(crate) fn run_if_requested() -> bool {
    let mut args = env::args_os().skip(1);
    let setup = match args.next() {
        Some(flag) if flag == WORKER => false,
        Some(flag) if flag == setup::WORKER => true,
        _ => return false,
    };
    let result = (|| -> io::Result<()> {
        let mut text = || args.next().and_then(|s| s.into_string().ok());
        let chat = text()
            .and_then(|s| s.parse::<Uuid>().ok())
            .ok_or_else(|| invalid("missing run id"))?;
        // Whatever the command started ends with this process.
        #[cfg(windows)]
        crate::bind_process_tree()?;
        let chats = crate::Store::open_default()?.chats()?;
        if !setup {
            return chats.run_precheck(chat);
        }
        let starter = text()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| invalid("missing scheduler"))?;
        chats.run_setup(chat, starter)
    })();
    if let Err(e) = result {
        eprintln!("ruca-precheck: {e}");
        std::process::exit(1)
    }
    true
}

impl Chats {
    /// Starts this program again beside the scheduler for a run's command, in `folder`.
    pub(super) fn start_worker(
        &self,
        flag: &str,
        run: Uuid,
        folder: &Path,
        worker: &Path,
    ) -> io::Result<()> {
        let profile = self
            .store
            .root
            .parent()
            .ok_or_else(|| invalid("The session store has no profile directory"))?;
        let mut command = Command::new(worker.canonicalize()?);
        // An app started from the Finder lacks the folders the user's own commands are in.
        shell_env::settle();
        shell_env::lend(&mut command, false);
        crate::own_programs::lend(&mut command, profile, worker);
        command
            .arg(flag)
            .arg(run.to_string())
            .arg(std::process::id().to_string())
            .current_dir(folder)
            .env("RUCA_HOME", profile)
            .env("ORCA_RUST_HOME", profile)
            .env_remove("RUCA_TERMINAL_HANDLE")
            .env_remove(bots::made_in::CHAT_ENV)
            .env_remove(bots::made_in::TURN_ENV)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        crate::detach(&mut command);
        let mut child = command.spawn()?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }

    /// Start the precheck of a claimed run in the automation's own folder. Like Orca, a New run
    /// gets its worktree only after the precheck passed, so a skipped one leaves nothing behind.
    pub(super) fn start_precheck(&self, chat: Uuid, worker: &Path) -> io::Result<()> {
        let started = (|| -> io::Result<()> {
            let bot: String = self
                .db
                .query_row(
                    "SELECT bot FROM bot_work WHERE chat=?",
                    [chat.to_string()],
                    |r| r.get(0),
                )
                .map_err(db_err)?;
            let folder = self.bot(bot.parse().map_err(io::Error::other)?)?.cwd;
            self.start_worker(WORKER, chat, &folder, worker)
        })();
        if let Err(e) = &started {
            self.finish_precheck(chat, Finished::without(&format!("Precheck failed: {e}")))?;
        }
        started
    }

    pub(super) fn run_precheck(&self, chat: Uuid) -> io::Result<()> {
        let id = chat.to_string();
        // Paused since the slot was claimed: the run waits, and its check comes after the pause.
        let claimed = self
            .db
            .query_row(
                "UPDATE schedule_run_options SET state=iif(EXISTS(
                    SELECT 1 FROM bot_work w JOIN paused_bots p ON p.bot=w.bot WHERE w.chat=?1),'deferred','running')
                 WHERE chat=?1 AND state='waiting' RETURNING state='running'",
                [&id],
                |r| r.get::<_, bool>(0),
            )
            .optional()
            .map_err(db_err)?;
        match claimed {
            Some(true) => {}
            Some(false) => return Ok(()),
            None => return Err(invalid("precheck already started")),
        }
        let (command, seconds): (String, u32) = self
            .db
            .query_row(
                "SELECT precheck,precheck_seconds FROM schedule_run_options WHERE chat=?",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(db_err)?;
        let stop = || {
            self.db
                .query_row(
                    "SELECT state<>'running' FROM schedule_run_options WHERE chat=?",
                    [&id],
                    |r| r.get(0),
                )
                // A busy database says nothing. The time limit still holds.
                .unwrap_or(false)
                .then_some("Precheck canceled.")
        };
        let finished = execute("Precheck", &command, &[], seconds, stop)
            .unwrap_or_else(|e| Finished::without(&format!("Precheck failed: {e}")));
        self.finish_precheck(chat, finished)
    }

    fn finish_precheck(&self, chat: Uuid, finished: Finished) -> io::Result<()> {
        let id = chat.to_string();
        let state = if finished.problem.is_some() {
            "skipped_precheck"
        } else {
            "passed"
        };
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let changed = tx
            .execute(
                "UPDATE schedule_run_options SET state=?,stdout=?,stderr=?
                 WHERE chat=? AND state IN ('waiting','running')",
                params![state, finished.stdout, finished.stderr, id],
            )
            .map_err(db_err)?;
        if changed == 1 {
            tx.execute(
                "UPDATE bot_work SET error=? WHERE chat=?",
                params![finished.problem, id],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)
    }
}

#[cfg(unix)]
pub(in crate::chat) fn shell(command: &str) -> Command {
    use std::os::unix::process::CommandExt;
    let mut shell = Command::new("/bin/sh");
    shell.arg("-c").arg(command).process_group(0);
    shell
}

#[cfg(windows)]
fn shell(command: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let root = env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut shell = Command::new(Path::new(&root).join("System32").join("cmd.exe"));
    // cmd.exe has its own quoting: with /s it drops only the outer quotes.
    shell.raw_arg(format!("/d /s /c \"{command}\""));
    shell
}

/// Whether the child ended. It stays unreaped, which keeps its process group ID from being reused.
#[cfg(unix)]
pub fn ended(child: &mut Child) -> io::Result<bool> {
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
    // SAFETY: info is a valid siginfo_t, zeroed so that "still running" reads as pid 0.
    unsafe {
        if libc::waitid(libc::P_PID, child.id() as libc::id_t, &mut info, flags) != 0 {
            let e = io::Error::last_os_error();
            return if e.kind() == io::ErrorKind::Interrupted {
                Ok(false)
            } else {
                Err(e)
            };
        }
        Ok(info.si_pid() != 0)
    }
}

#[cfg(windows)]
pub fn ended(child: &mut Child) -> io::Result<bool> {
    child.try_wait().map(|status| status.is_some())
}

pub(in crate::chat) fn keep_tail(
    mut pipe: impl io::Read + Send + 'static,
) -> impl FnOnce() -> String {
    let tail = Arc::new(Mutex::new(Vec::new()));
    let kept = tail.clone();
    let reader = std::thread::spawn(move || {
        let mut chunk = [0_u8; 4096];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let mut kept = kept.lock().unwrap();
                    kept.extend_from_slice(&chunk[..n]);
                    let extra = kept.len().saturating_sub(OUTPUT_BYTES);
                    kept.drain(..extra);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    });
    move || {
        // A process that left the group can hold the pipe open. Do not wait for it.
        let deadline = Instant::now() + Duration::from_secs(1);
        while !reader.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let text = crate::plain_transcript(&tail.lock().unwrap());
        let skip = text.chars().count().saturating_sub(OUTPUT_CHARS);
        text.chars().skip(skip).collect()
    }
}

/// Why a command did not run to its end.
pub(in crate::chat) enum Stopped {
    Late,
    Canceled,
    Lost(io::Error),
}

/// Waits for a `shell` and stops its group when it ends, at its time limit, or once `canceled`
/// says so. With `detached` also what left the group, as a server that goes into the background.
#[cfg_attr(windows, allow(unused_variables))]
pub(in crate::chat) fn supervise(
    child: &mut Child,
    limit: Duration,
    detached: bool,
    canceled: impl Fn() -> bool,
) -> io::Result<Result<std::process::ExitStatus, Stopped>> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let mut tree = detached
        .then(|| crate::resources::turn_tree::TurnTree::below(child.id()).ok())
        .flatten();
    let deadline = Instant::now() + limit;
    let mut next_check = Instant::now();
    let stopped = loop {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(tree) = &mut tree {
            tree.follow();
        }
        match ended(child) {
            Ok(true) => break None,
            Ok(false) => {}
            Err(e) => break Some(Stopped::Lost(e)),
        }
        if Instant::now() >= deadline {
            break Some(Stopped::Late);
        }
        if Instant::now() >= next_check {
            if canceled() {
                break Some(Stopped::Canceled);
            }
            next_check = Instant::now() + Duration::from_millis(500);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // SAFETY: the shell leads this group and is not reaped yet.
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    drop(tree);
    let _ = child.kill();
    let status = child.wait()?;
    Ok(stopped.map_or(Ok(status), Err))
}

/// Runs `command`, the run's `what`, in the current directory, until `stop` has a reason.
pub(super) fn execute(
    what: &str,
    command: &str,
    variables: &[(&str, OsString)],
    seconds: u32,
    stop: impl Fn() -> Option<&'static str>,
) -> io::Result<Finished> {
    let mut child = shell(command)
        .envs(variables.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = keep_tail(child.stdout.take().unwrap());
    let stderr = keep_tail(child.stderr.take().unwrap());
    let limit = Duration::from_secs(seconds.into());
    let why = std::cell::Cell::new(None);
    let canceled = || {
        why.set(stop());
        why.get().is_some()
    };
    let problem = match supervise(&mut child, limit, true, canceled)? {
        Ok(status) => (!status.success()).then(|| {
            let code = status
                .code()
                .map_or_else(|| "unknown".to_owned(), |code| code.to_string());
            format!("{what} exited with code {code}.")
        }),
        Err(Stopped::Late) => Some(format!("{what} timed out after {seconds}s.")),
        Err(Stopped::Canceled) => why.get().map(str::to_owned),
        Err(Stopped::Lost(e)) => Some(format!("{what} failed: {e}")),
    };
    Ok(Finished {
        problem,
        stdout: stdout(),
        stderr: stderr(),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn run(command: &str) -> Finished {
        execute("Precheck", command, &[], 30, || None).unwrap()
    }

    #[test]
    fn output_is_bounded_and_every_failure_has_a_reason() {
        let long = run("yes | head -c 200000; echo; echo end; exit 3");
        assert_eq!(
            long.problem.as_deref(),
            Some("Precheck exited with code 3.")
        );
        assert_eq!(long.stdout.chars().count(), OUTPUT_CHARS);
        assert!(long.stdout.trim_end().ends_with("end"));
        // What a passed precheck left in the background ends with it.
        let started = Instant::now();
        let passed = run("sleep 60 & exit 0");
        assert_eq!(passed.problem, None);
        assert!(started.elapsed() < Duration::from_secs(20));
        let killed = run("kill -9 $$");
        assert_eq!(
            killed.problem.as_deref(),
            Some("Precheck exited with code unknown.")
        );
    }

    /// As a server that makes a session of its own.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn what_left_the_group_ends_with_the_command_too() {
        let done = run(
            r#"perl -MPOSIX -e 'POSIX::setsid(); exec "sleep", "300"' >/dev/null 2>&1 & echo $!; sleep 2"#,
        );
        assert_eq!(done.problem, None, "{done:?}");
        let left: i32 = done.stdout.trim().parse().unwrap();
        let end = Instant::now() + Duration::from_secs(30);
        // SAFETY: signal 0 only asks whether the process is there.
        while unsafe { libc::kill(left, 0) } == 0 {
            assert!(Instant::now() < end, "{done:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
