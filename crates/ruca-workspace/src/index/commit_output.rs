//! A failed hook may write its diagnosis to either stream. Drain both while
//! Git runs, keeping a bounded amount without interrupting Git or its hooks.
use std::{
    io::{self, Read},
    process::{Command, Stdio},
};

fn read(mut pipe: impl Read) -> io::Result<String> {
    const LIMIT: u64 = 64 * 1024;
    let mut bytes = Vec::new();
    pipe.by_ref().take(LIMIT).read_to_end(&mut bytes)?;
    let truncated = io::copy(&mut pipe, &mut io::sink())? > 0;
    let mut text = String::from_utf8_lossy(&bytes).trim_end().to_owned();
    if truncated {
        text.push_str("\n[Output truncated after 64 KiB]");
    }
    Ok(text)
}

pub(super) fn run(command: &mut Command) -> io::Result<String> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (out, err) = std::thread::scope(|scope| {
        let reading = scope.spawn(|| read(stderr));
        let out = read(stdout);
        (out, reading.join().unwrap())
    });
    let status = child.wait()?;
    if status.success() {
        // A broken display stream never means another commit is required.
        return Ok(out.unwrap_or_default());
    }
    let detail = [err.unwrap_or_default(), out.unwrap_or_default()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    Err(io::Error::other(if detail.is_empty() {
        format!("Git commit failed ({status}).")
    } else {
        detail
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_hook_output_is_drained_but_not_retained_in_memory() {
        let bytes = "x".repeat(128 * 1024);
        let mut input = bytes.as_bytes();
        let out = super::read(&mut input).unwrap();
        assert!(input.is_empty());
        assert!(out.ends_with("[Output truncated after 64 KiB]"));
        assert!(out.len() < 66_000);
    }
}
