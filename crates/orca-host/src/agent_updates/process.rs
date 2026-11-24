use std::{env, io, path::Path, process::Stdio, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt};

async fn probe_output(pipe: Option<impl AsyncRead + Unpin>) -> io::Result<Vec<u8>> {
    let Some(pipe) = pipe else {
        return Ok(Vec::new());
    };
    const MAX: u64 = 8192;
    let mut bytes = Vec::new();
    pipe.take(MAX + 1).read_to_end(&mut bytes).await?;
    if bytes.len() as u64 > MAX {
        return Err(io::Error::other("Agent CLI output limit exceeded"));
    }
    Ok(bytes)
}

pub(super) async fn invoke(
    agent: &str,
    program: &Path,
    args: &[&str],
    probe: bool,
) -> io::Result<String> {
    let mut cmd = crate::child_tree::command(program)?;
    cmd.args(args).env_clear();
    // The provider updates its own installation as the owner. Never pass pairing or provider tokens.
    for key in [
        "HOME",
        "USERPROFILE",
        "SystemRoot",
        "WINDIR",
        "LOCALAPPDATA",
        "APPDATA",
        "TMPDIR",
        "TEMP",
        "TMP",
        "LANG",
    ] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    if agent == "claude"
        && let Some(dir) = env::var_os("CLAUDE_CONFIG_DIR").filter(|p| Path::new(p).is_absolute())
    {
        cmd.env("CLAUDE_CONFIG_DIR", dir);
    }
    let bin = program
        .parent()
        .ok_or_else(|| io::Error::other("Missing installation directory"))?;
    let mut path = vec![bin.to_path_buf()];
    #[cfg(unix)]
    path.extend(["/usr/bin", "/bin"].map(std::path::PathBuf::from));
    #[cfg(windows)]
    if let Some(system) = env::var_os("SystemRoot") {
        path.push(Path::new(&system).join("System32"))
    }
    cmd.env("PATH", env::join_paths(path).map_err(io::Error::other)?);
    let home = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .ok_or_else(|| io::Error::other("Owner home unavailable"))?;
    let output = || if probe { Stdio::piped() } else { Stdio::null() };
    let mut child = cmd
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(output())
        .stderr(output())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    #[cfg(unix)]
    let group = crate::child_tree::Group::of(&child)?;
    #[cfg(unix)]
    let exit = group.exit();
    #[cfg(windows)]
    let exit = async { child.wait().await.map(|s| s.success()) };
    let out = tokio::time::timeout(Duration::from_secs(if probe { 5 } else { 600 }), async {
        tokio::try_join!(probe_output(stdout), probe_output(stderr), exit)
    })
    .await;
    #[cfg(unix)]
    group.stop();
    #[cfg(windows)]
    let _ = child.start_kill();
    let _ = child.wait().await;
    let (out, err, success) =
        out.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Agent CLI timed out"))??;
    if !success {
        return Err(io::Error::other("Agent CLI exited unsuccessfully"));
    }
    Ok(if probe {
        orca_terminal::agents::version_lines(&out, &err)
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        String::new()
    })
}
