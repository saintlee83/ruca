//! Runs the archive script of a project in a workspace, before that is deleted: without a
//! terminal, for a limited time, and with what it printed kept for the user.
use super::*;
use std::{fmt, sync::atomic::AtomicBool};

/// Orca's time limit.
pub const LIMIT: Duration = Duration::from_secs(120);

/// Why a workspace stays: its script did not end well.
#[derive(Debug)]
pub struct Failed {
    pub folder: PathBuf,
    why: String,
    /// The end of what it printed, as plain text.
    pub output: String,
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "The archive script {}", self.why)
    }
}

impl std::error::Error for Failed {}

/// Runs `script` in `folder` until it ends, for `limit` at most, or until `stop` is set. What it
/// leaves running in the background is stopped with it, unless that detached itself.
#[cfg(unix)]
pub fn run(
    script: &str,
    folder: &Path,
    variables: &[(&str, OsString)],
    limit: Duration,
    stop: &AtomicBool,
) -> Result<(), Failed> {
    use schedule::precheck::{Stopped, keep_tail, shell, supervise};
    use std::sync::atomic::Ordering;
    let failed = |why: String, output: String| Failed {
        folder: folder.to_owned(),
        why,
        output,
    };
    let mut output = String::new();
    let ended = (|| -> io::Result<Result<_, Stopped>> {
        // An app started from the Finder lacks the folders the user's own commands are in.
        shell_env::settle();
        let mut command = shell(script);
        shell_env::lend(&mut command, false);
        for key in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
            command.env_remove(key);
        }
        // One pipe for both, so that the lines keep their order.
        let (reader, writer) = io::pipe()?;
        command
            .current_dir(folder)
            .envs(variables.iter().map(|(name, value)| (name, value)))
            // Nobody is there to answer.
            .env("GIT_TERMINAL_PROMPT", "0")
            .env_remove("RUCA_TERMINAL_HANDLE")
            .env_remove(bots::made_in::CHAT_ENV)
            .env_remove(bots::made_in::TURN_ENV)
            .stdin(Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer);
        let canceled = || stop.load(Ordering::Relaxed);
        if canceled() {
            return Ok(Err(Stopped::Canceled));
        }
        let mut child = command.spawn()?;
        // It holds the other end of the pipe.
        drop(command);
        let tail = keep_tail(reader);
        let ended = supervise(&mut child, limit, false, canceled);
        output = tail();
        ended
    })();
    let why = match ended {
        Ok(Ok(status)) if status.success() => return Ok(()),
        Ok(Ok(status)) => match status.code() {
            Some(code) => format!("failed with exit code {code}"),
            None => "was ended by another program".into(),
        },
        Ok(Err(Stopped::Late)) => format!("did not end within {} seconds", limit.as_secs()),
        Ok(Err(Stopped::Canceled)) => "was stopped".into(),
        Ok(Err(Stopped::Lost(e))) | Err(e) => format!("could not be run: {e}"),
    };
    Err(failed(why, output))
}

/// Windows has no shell for it, and is not asked to run one.
#[cfg(windows)]
pub fn run(
    _: &str,
    folder: &Path,
    _: &[(&str, OsString)],
    _: Duration,
    _: &AtomicBool,
) -> Result<(), Failed> {
    Err(Failed {
        folder: folder.to_owned(),
        why: "needs a POSIX shell".into(),
        output: String::new(),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    fn run_in(folder: &Path, script: &str, limit: u64) -> Result<(), Failed> {
        let name = [("ORCA_WORKSPACE_NAME", "topic".into())];
        let stop = AtomicBool::new(false);
        run(script, folder, &name, Duration::from_secs(limit), &stop)
    }

    #[test]
    fn it_runs_in_the_workspace_with_its_variables_and_its_failure_has_the_output() {
        let folder = tempfile::tempdir().unwrap();
        run_in(folder.path(), "echo $ORCA_WORKSPACE_NAME > out", 90).unwrap();
        let out = fs::read_to_string(folder.path().join("out")).unwrap();
        assert_eq!(out, "topic\n");
        let script = "echo one; echo two >&2; printf '\\033[31mthree'; exit 3";
        let failed = run_in(folder.path(), script, 90).unwrap_err();
        assert_eq!(
            failed.to_string(),
            "The archive script failed with exit code 3"
        );
        assert_eq!(failed.output, "one\ntwo\nthree");
        assert_eq!(failed.folder, folder.path());
        let gone = run_in(&folder.path().join("gone"), "true", 90).unwrap_err();
        assert!(gone.to_string().contains("could not be run"), "{gone}");
    }

    #[test]
    fn a_late_a_stopped_and_a_left_behind_program_end() {
        let folder = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let late = run_in(folder.path(), "echo begun; sleep 300", 1).unwrap_err();
        assert_eq!(late.output, "begun\n");
        assert!(late.to_string().contains("did not end within 1 seconds"));
        // Its background job would write into the workspace while that is deleted.
        let script = "(sleep 2; echo x > late) & echo done";
        run_in(folder.path(), script, 90).unwrap();
        let stop = AtomicBool::new(false);
        let stopped = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(300));
                stop.store(true, Ordering::Relaxed);
            });
            run("sleep 300", folder.path(), &[], LIMIT, &stop).unwrap_err()
        });
        assert!(stopped.to_string().contains("was stopped"));
        // Set before it began, too.
        run("echo x > never", folder.path(), &[], LIMIT, &stop).unwrap_err();
        thread::sleep(Duration::from_secs(3));
        assert!(!folder.path().join("late").exists() && !folder.path().join("never").exists());
        assert!(started.elapsed() < Duration::from_secs(90));
    }

    /// As a server that other workspaces use too, or an upload that outlives the workspace.
    #[test]
    fn a_program_that_detached_itself_goes_on() {
        let folder = tempfile::tempdir().unwrap();
        let script = r#"perl -MPOSIX -e 'POSIX::setsid(); exec "sleep", "300"' >/dev/null 2>&1 & echo $! > pid; sleep 2"#;
        run_in(folder.path(), script, 90).unwrap();
        let pid = fs::read_to_string(folder.path().join("pid")).unwrap();
        let pid: i32 = pid.trim().parse().unwrap();
        // SAFETY: the process of the script above, which nothing else ends or waits for.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    }
}
