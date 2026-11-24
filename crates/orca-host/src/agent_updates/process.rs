use std::{env, io, path::Path, process::Stdio, time::Duration};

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
    cmd.current_dir(home).stdin(Stdio::null());
    let (out, err, success) = crate::child_tree::capture(
        cmd,
        probe,
        8192,
        Duration::from_secs(if probe { 5 } else { 600 }),
    )
    .await?;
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
