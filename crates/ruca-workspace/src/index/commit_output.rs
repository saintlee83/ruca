//! Git or a failed hook may write its diagnosis to either stream. Drain both while
//! Git runs, keeping a bounded amount without interrupting Git or its hooks.
use super::{
    online::{Heard, Online},
    remote::{listen, rest},
};
use std::{io, process::Command};

/// What a stream said once Git ended. A program that a hook left running can go on with it.
fn text(said: &Heard) -> String {
    let (bytes, truncated) = rest(said);
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim_end();
    if !truncated {
        return text.to_owned();
    }
    // What is left of a word cut in two can be the rest of a password.
    let (_, text) = text.split_once(char::is_whitespace).unwrap_or_default();
    format!("{text}\n[Output truncated to its last 64 KiB]")
}

/// Runs `command`, which `online` can stop. The error is then of the kind `Interrupted`.
pub(super) fn run(mut command: Command, online: Option<&Online>) -> io::Result<String> {
    let ((out, to_out), (err, to_err)) = (io::pipe()?, io::pipe()?);
    command.stdout(to_out).stderr(to_err);
    let (out, err) = (listen(out), listen(err));
    let status = match online {
        Some(online) => online.local(command, &[err.clone(), out.clone()])?,
        None => {
            let status = command.status()?;
            // It holds an end of each pipe.
            drop(command);
            status
        }
    };
    if status.success() {
        return Ok(text(&out));
    }
    let detail = [text(&err), text(&out)]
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
            let out = super::text(&super::listen(std::io::Cursor::new(bytes)));
            assert!(out.ends_with("[Output truncated to its last 64 KiB]"));
            assert!(out.contains("y end\n") && out.len() < 66_000);
            assert!(!out.contains("first") && !out.contains("er2"), "{cut}");
        }
        assert_eq!(
            super::text(&super::listen(&b"all of it\n"[..])),
            "all of it"
        );
    }
}
