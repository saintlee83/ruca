//! Runs the formatter the profile's owner chose for a project over a file's text.

use ruca_workspace::formatter::{Formatter, Include};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long a formatter may take before the file is saved without it.
const LIMIT: Duration = Duration::from_secs(5);
/// One byte more than a file the editor saves can hold, so that output cut short is told apart.
const MAX_BYTES: u64 = crate::document::MAX_BYTES as u64 + 1;

fn drain(from: impl Read + Send + 'static, to: mpsc::Sender<(bool, Vec<u8>)>, errors: bool) {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = from.take(MAX_BYTES).read_to_end(&mut bytes);
        let _ = to.send((errors, bytes));
    });
}

/// The text as the formatter leaves it, or `None` for a file it is not chosen for. `file` is
/// the path inside `workspace`. The program reads the text on its input and prints the result.
pub fn format(
    config: &Formatter,
    workspace: &Path,
    file: &Path,
    text: &str,
) -> io::Result<Option<String>> {
    // A name that is not UTF-8 matches no pattern.
    let parts: Option<Vec<&str>> = file.iter().map(|part| part.to_str()).collect();
    let include = Include::compile(&config.include)?;
    let Some(parts) = parts.filter(|parts| include.matches(parts)) else {
        return Ok(None);
    };
    // The program that was chosen, not whatever has taken its place since.
    if Formatter::hash(&std::fs::File::open(&config.program)?)? != config.sha256 {
        return Err(io::Error::other(
            "the formatter is not the program that was chosen; save the project's settings to choose it as it is now",
        ));
    }
    let absolute = workspace.join(file);
    // A file named like an option or a response file is not read as one.
    let relative = match parts.join("/") {
        path if path.starts_with(['-', '@']) => format!("./{path}"),
        path => path,
    };
    let args = config.args.iter().map(|arg| {
        arg.replace("${file}", &absolute.to_string_lossy())
            .replace("${relativeFile}", &relative)
    });
    let mut child = Command::new(&config.program)
        .args(args)
        .current_dir(workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (mut input, output, errors) = (
        child.stdin.take().expect("piped"),
        child.stdout.take().expect("piped"),
        child.stderr.take().expect("piped"),
    );
    // Written beside the reading, so that neither side waits on a full pipe.
    let typed = text.to_owned();
    std::thread::spawn(move || input.write_all(typed.as_bytes()));
    let (to, from) = mpsc::channel();
    drain(output, to.clone(), false);
    drain(errors, to, true);
    let until = Instant::now() + LIMIT;
    let mut read = [Vec::new(), Vec::new()];
    for _ in 0..2 {
        match from.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok((errors, bytes)) => read[usize::from(errors)] = bytes,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::other("the formatter took longer than 5 seconds"));
            }
        }
    }
    let [output, errors] = read;
    // Never saved: the rest of the file would be lost.
    if output.len() as u64 >= MAX_BYTES {
        let _ = child.kill();
        let _ = child.wait();
        return Err(io::Error::other(
            "the formatter printed more than the 4 MiB the editor can save",
        ));
    }
    // A program may close its output and still not end: the same deadline holds.
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("the formatter took longer than 5 seconds"));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    if !status.success() {
        let said = String::from_utf8_lossy(&errors);
        let said: String = said.trim().chars().take(300).collect();
        return Err(io::Error::other(if said.is_empty() {
            "the formatter failed".to_owned()
        } else {
            said
        }));
    }
    let formatted = String::from_utf8(output)
        .map_err(|_| io::Error::other("the formatter printed text that is not UTF-8"))?;
    // A program that prints nothing did not format: the file is not emptied for it.
    if formatted.trim().is_empty() && !text.trim().is_empty() {
        return Err(io::Error::other("the formatter printed nothing"));
    }
    Ok(Some(formatted))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_chosen_program_formats_the_files_it_is_chosen_for() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let program = |name: &str, script: &str| -> io::Result<_> {
            let path = folder.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n"))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
            Ok(path)
        };
        let workspace = folder.path().join("w");
        std::fs::create_dir(&workspace)?;
        let chosen = |path: &Path, args: &[&str]| {
            let args = args.iter().map(|arg| (*arg).to_owned()).collect();
            Formatter::selected(path, args, vec!["**/*.txt".into()])
        };
        let run = |config: &Formatter, file: &str| {
            let said = format(config, &workspace, Path::new(file), "hello\n");
            said.map_err(|e| e.to_string())
        };

        // The text goes in and comes out, with the file's name where the arguments ask.
        let upper = program("upper", r#"tr a-z A-Z; echo "$1""#)?;
        let config = chosen(&upper, &["in ${relativeFile}"])?;
        let formatted = run(&config, "src/notes.txt");
        assert_eq!(formatted, Ok(Some("HELLO\nin src/notes.txt\n".into())));
        // A name that starts like an option reaches the program as a path.
        let config = chosen(&upper, &["${relativeFile}"])?;
        assert_eq!(
            run(&config, "-rf.txt"),
            Ok(Some("HELLO\n./-rf.txt\n".into()))
        );
        // Another kind of file, and a hidden one, are left alone.
        assert_eq!(run(&config, "src/notes.md"), Ok(None));
        assert_eq!(run(&config, ".git/notes.txt"), Ok(None));

        // A failure says what the program said, and no output is not a result.
        let broken = program("broken", "cat >/dev/null; echo 'line 3: no' >&2; exit 2")?;
        let said = run(&chosen(&broken, &[])?, "a.txt");
        assert_eq!(said, Err("line 3: no".into()));
        let silent = program("silent", "cat >/dev/null")?;
        let said = run(&chosen(&silent, &[])?, "a.txt");
        assert_eq!(said, Err("the formatter printed nothing".into()));

        // Text up to the editor's limit comes back whole, and more is refused, never cut short.
        let extra = folder.path().join("extra");
        std::fs::write(&extra, "x")?;
        let cat = Path::new("/bin/cat");
        let same = chosen(cat, &[])?;
        let more = chosen(cat, &["-", &extra.to_string_lossy()])?;
        let large = "x".repeat(crate::document::MAX_BYTES);
        let whole = |config| format(config, &workspace, Path::new("a.txt"), &large);
        assert!(whole(&same)?.is_some_and(|text| text == large));
        assert!(whole(&more).is_err());

        // A program replaced after it was chosen is not run.
        std::fs::write(&upper, "#!/bin/sh\ntouch ran\n")?;
        assert!(
            run(&config, "a.txt")
                .unwrap_err()
                .contains("not the program")
        );
        assert!(!workspace.join("ran").exists());
        Ok(())
    }
}
