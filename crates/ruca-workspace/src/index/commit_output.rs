//! Git or a failed hook may write its diagnosis to either stream. Drain both while
//! Git runs, keeping a bounded amount without interrupting Git or its hooks.
use std::{
    io::{self, Read},
    process::{Command, Stdio},
};

fn read(mut pipe: impl Read) -> io::Result<String> {
    const LIMIT: usize = 64 * 1024;
    let mut bytes = Vec::new();
    let mut truncated = false;
    // The end says how it ended.
    while pipe.by_ref().take(LIMIT as u64).read_to_end(&mut bytes)? > 0 {
        let more = bytes.len().saturating_sub(LIMIT);
        truncated |= more > 0;
        bytes.drain(..more);
    }
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim_end();
    if !truncated {
        return Ok(text.to_owned());
    }
    // What is left of a word cut in two can be the rest of a password.
    let (_, text) = text.split_once(char::is_whitespace).unwrap_or_default();
    Ok(format!("{text}\n[Output truncated to its last 64 KiB]"))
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
        format!("Git failed ({status}).")
    } else {
        detail
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn of_long_hook_output_only_the_end_is_retained() {
        let bytes = format!(
            "first {}hunter2 {}end\n",
            "x ".repeat(64),
            "y ".repeat(32762)
        );
        // The cut goes through every place of the password.
        for cut in 0..8 {
            let bytes = format!("{bytes}{}", "z".repeat(cut));
            let mut input = bytes.as_bytes();
            let out = super::read(&mut input).unwrap();
            assert!(input.is_empty());
            assert!(out.ends_with("[Output truncated to its last 64 KiB]"));
            assert!(out.contains("y end\n") && out.len() < 66_000);
            assert!(!out.contains("first") && !out.contains("er2"), "{cut}");
        }
        assert_eq!(super::read(&b"all of it\n"[..]).unwrap(), "all of it");
    }
}
