use crate::shares::Fault;
use std::{
    path::Path,
    process::Stdio,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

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

pub(super) async fn run(
    program: &Path,
    cwd: &Path,
    home: &Path,
    args: &[String],
    input: &str,
) -> Result<String, Fault> {
    let mut command = crate::child_tree::command(program).map_err(|_| FAILED)?;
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
    let group = crate::child_tree::Group::of(&child).map_err(|_| FAILED)?;
    #[cfg(unix)]
    let exit = async { group.exit().await.map_err(|_| FAILED) };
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
