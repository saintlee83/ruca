//! One persistent tmux control-mode client. A stopped or replaced server cannot receive later commands.
use anyhow::{Context, Result, bail, ensure};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdout},
    time::timeout,
};

pub(super) struct Control {
    child: Child,
    output: BufReader<ChildStdout>,
    usable: bool,
}
impl Control {
    pub(super) async fn attach(
        bin: &Path,
        socket: &Path,
        leader: &str,
        home: &Path,
    ) -> Result<Self> {
        let mut cmd = tokio::process::Command::new(bin);
        let mut child = cmd
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .env("TERM", "xterm-256color")
            .env("LC_ALL", "C")
            .args(["-N", "-C", "-S"])
            .arg(socket)
            .args([
                "attach-session",
                "-f",
                "no-output,ignore-size",
                "-t",
                leader,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let output = BufReader::new(
            child
                .stdout
                .take()
                .context("tmux control output unavailable")?,
        );
        let mut this = Self {
            child,
            output,
            usable: true,
        };
        ensure!(
            timeout(Duration::from_secs(4), this.reply()).await??.0,
            "The selected tmux server refused the control connection"
        );
        Ok(this)
    }
    async fn line(&mut self) -> Result<String> {
        let mut line = Vec::new();
        loop {
            let data = self.output.fill_buf().await?;
            ensure!(!data.is_empty(), "The approved tmux client disconnected");
            let n = data
                .iter()
                .position(|b| *b == b'\n')
                .map_or(data.len(), |p| p + 1);
            ensure!(
                line.len() + n <= 16 * 1024,
                "tmux control line exceeds limit"
            );
            let end = data[n - 1] == b'\n';
            line.extend_from_slice(&data[..n]);
            self.output.consume(n);
            if end {
                line.pop();
                return String::from_utf8(line).context("Invalid tmux control frame");
            }
        }
    }
    async fn reply(&mut self) -> Result<(bool, Vec<String>)> {
        let mut header: Option<String> = None;
        let mut rows = Vec::new();
        for _ in 0..256 {
            let line = self.line().await?;
            if let Some(key) = header.as_deref() {
                if line.strip_prefix("%end ") == Some(key) {
                    return Ok((true, rows));
                }
                if line.strip_prefix("%error ") == Some(key) {
                    return Ok((false, Vec::new()));
                }
                ensure!(rows.len() < 128, "tmux reply exceeded limit");
                rows.push(line);
            } else if let Some(key) = line.strip_prefix("%begin ") {
                ensure!(
                    key.split(' ').count() == 3 && key.split(' ').all(|s| s.parse::<u64>().is_ok()),
                    "Invalid tmux response"
                );
                header = Some(key.to_owned())
            } else if line.starts_with("%exit") {
                bail!("The selected tmux server stopped")
            }
        }
        bail!("tmux exceeded response limit")
    }
    pub(super) async fn call(&mut self, args: &[&str]) -> Result<Vec<String>> {
        ensure!(self.usable, "The selected tmux control connection ended");
        // All arguments are parsed by tmux, not a shell. Prevent tmux command separators and expansions
        // in peer data by accepting such data only as hex, enumerated flags, or checked pane IDs.
        let mut line = String::new();
        for arg in args {
            ensure!(!arg.chars().any(char::is_control), "Invalid tmux argument");
            if !line.is_empty() {
                line.push(' ')
            }
            line.push('\'');
            line.push_str(&arg.replace('\'', "'\"'\"'"));
            line.push('\'');
        }
        line.push('\n');
        self.usable = false;
        let result = timeout(Duration::from_secs(4), async {
            self.child
                .stdin
                .as_mut()
                .context("tmux input is closed")?
                .write_all(line.as_bytes())
                .await?;
            self.reply().await
        })
        .await??;
        self.usable = true;
        ensure!(result.0, "The approved tmux operation was refused");
        Ok(result.1)
    }
}
