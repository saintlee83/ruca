use crate::shares::Fault;
use std::{
    path::Path,
    process::Stdio,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
};

const FAILED: Fault = (
    "formatter_failed",
    "The approved formatter did not complete successfully",
);
const OUTPUT_LIMIT: Fault = (
    "formatter_output_limit",
    "Formatter stdout and stderr exceeded 512 KiB",
);
const DEADLINE: Fault = ("formatter_timeout", "The formatter exceeded ten seconds");
const OUTPUT: usize = 512 * 1024;

async fn drain(
    mut pipe: impl AsyncRead + Unpin,
    count: &AtomicUsize,
    keep: bool,
) -> Result<Vec<u8>, Fault> {
    let mut buffer = [0u8; 8192];
    let mut output = Vec::new();
    loop {
        let n = pipe.read(&mut buffer).await.map_err(|_| FAILED)?;
        if n == 0 {
            return Ok(output);
        }
        if count.fetch_add(n, Ordering::Relaxed) + n > OUTPUT {
            return Err(OUTPUT_LIMIT);
        }
        if keep {
            output.extend_from_slice(&buffer[..n]);
        }
    }
}

#[cfg(unix)]
struct Group(rustix::process::Pid);
#[cfg(unix)]
impl Group {
    fn stop(&self) {
        let _ = rustix::process::kill_process_group(self.0, rustix::process::Signal::KILL);
    }
    async fn exit(&self) -> Result<bool, Fault> {
        use rustix::process::{WaitId, WaitIdOptions as W, waitid};
        loop {
            // Leave the leader unreaped until its descendants have been terminated: the PGID stays pinned.
            match waitid(WaitId::Pid(self.0), W::EXITED | W::NOHANG | W::NOWAIT) {
                Ok(Some(status)) => {
                    self.stop();
                    return Ok(status.exit_status() == Some(0));
                }
                Ok(None) | Err(rustix::io::Errno::INTR) => {
                    tokio::time::sleep(Duration::from_millis(10)).await
                }
                Err(_) => return Err(FAILED),
            }
        }
    }
}

pub(super) async fn run(
    program: &Path,
    cwd: &Path,
    home: &Path,
    args: &[String],
    input: &str,
) -> Result<String, Fault> {
    #[cfg(windows)]
    let mut command = {
        let mut cmd = Command::new(std::env::current_exe().map_err(|_| FAILED)?);
        cmd.arg("--ruca-format-worker").arg(program);
        cmd
    };
    #[cfg(unix)]
    let mut command = {
        let mut cmd = Command::new(program);
        cmd.process_group(0);
        cmd
    };
    command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("TMPDIR", home)
        .env("TEMP", home)
        .env("TMP", home);
    #[cfg(unix)]
    command.env("PATH", "/usr/bin:/bin").env("LANG", "C.UTF-8");
    #[cfg(windows)]
    if let Some(system) = std::env::var_os("SystemRoot") {
        command
            .env("SystemRoot", &system)
            .env("WINDIR", &system)
            .env("PATH", Path::new(&system).join("System32"));
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| FAILED)?;
    let mut stdin = child.stdin.take().ok_or(FAILED)?;
    let stdout = child.stdout.take().ok_or(FAILED)?;
    let stderr = child.stderr.take().ok_or(FAILED)?;
    #[cfg(unix)]
    let group = Group(
        child
            .id()
            .and_then(|id| rustix::process::Pid::from_raw(id as i32))
            .ok_or(FAILED)?,
    );
    #[cfg(unix)]
    let exit = group.exit();
    #[cfg(windows)]
    let exit = async { child.wait().await.map(|s| s.success()).map_err(|_| FAILED) };
    let count = AtomicUsize::new(0);
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        let (_, out, _, ok) = tokio::try_join!(
            async move {
                stdin
                    .write_all(input.as_bytes())
                    .await
                    .map_err(|_| FAILED)?;
                drop(stdin);
                Ok(())
            },
            drain(stdout, &count, true),
            drain(stderr, &count, false),
            exit
        )?;
        if !ok {
            return Err(FAILED);
        }
        let text = String::from_utf8(out).map_err(|_| FAILED)?;
        if text.trim().is_empty() && !input.trim().is_empty() {
            return Err(("formatter_empty", "Formatter returned empty text"));
        }
        Ok(text)
    })
    .await
    .unwrap_or(Err(DEADLINE));
    #[cfg(unix)]
    group.stop();
    #[cfg(windows)]
    let _ = child.start_kill();
    let _ = child.wait().await;
    result
}

// The supervisor joins its own kill-on-close job *before* starting the approved executable.
// Terminating this process on timeout consequently terminates the formatter and its descendants.
#[cfg(windows)]
pub(crate) fn run_worker() -> anyhow::Result<bool> {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|arg| arg != "--ruca-format-worker") {
        return Ok(false);
    }
    let program = args
        .next()
        .ok_or_else(|| anyhow::anyhow!("Missing formatter executable"))?;
    orca_sessions::bind_process_tree()?;
    let status = std::process::Command::new(program).args(args).status()?;
    std::process::exit(if status.success() { 0 } else { 1 })
}
