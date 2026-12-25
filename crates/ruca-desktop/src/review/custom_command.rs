//! Orca's Custom command: a command line of the user's own that writes text in place of an
//! agent Ruca knows. It comes from Settings only, and runs without a shell: quotes and
//! backslashes group words, and nothing in it is expanded.
use std::{io, process::Command};

/// What the Source Control agent setting holds when the custom command is chosen.
pub(crate) const CHOICE: &str = "custom";
/// How messages and buttons name it.
pub(crate) const NAME: &str = "custom command";
const PROMPT: &str = "{prompt}";

fn words(line: &str) -> io::Result<Vec<String>> {
    let (mut words, mut word, mut quote) = (Vec::new(), None::<String>, None);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && matches!(c, '"' | '\'') {
            quote = Some(c);
            word.get_or_insert_default();
        } else if quote.is_none() && c.is_whitespace() {
            words.extend(word.take());
        } else {
            // On Windows it separates folders.
            let escapes = c == '\\' && quote != Some('\'') && !cfg!(windows);
            let next = if escapes { chars.next() } else { None };
            word.get_or_insert_default().push(next.unwrap_or(c));
        }
    }
    if quote.is_some() {
        return Err(io::Error::other(
            "The custom command has a quote that is not closed.",
        ));
    }
    words.extend(word);
    Ok(words)
}

/// A leading `NAME=value`, which sets a variable as it would in a shell.
fn variable(word: &str) -> Option<(String, String)> {
    let (name, value) = word.split_once('=')?;
    let mut letters = name.chars();
    let first = letters.next()?;
    ((first.is_ascii_alphabetic() || first == '_')
        && letters.all(|c| c.is_ascii_alphanumeric() || c == '_'))
    .then(|| (name.to_owned(), value.to_owned()))
}

/// What to start for the command `line`, and what it reads on standard input: the prompt,
/// unless an argument takes it.
pub(super) fn plan(line: &str, prompt: String) -> io::Result<(Command, String)> {
    let mut words = words(line)?.into_iter().peekable();
    let mut variables = Vec::new();
    while let Some(found) = words.peek().and_then(|word| variable(word)) {
        variables.push(found);
        words.next();
    }
    let name = words.next().ok_or_else(|| {
        io::Error::other(
            "The custom command is empty. Enter one in Settings → Git & Source Control.",
        )
    })?;
    let search = ruca_terminal::agents::search_path().unwrap_or_default();
    // The run starts in the repository, whose own files must not become the program.
    let program = ruca_workspace::diagnostics::locate(&name, &search)
        .filter(|program| program.is_absolute())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("The custom command’s program {name} was not found or can’t be run. Use the name of a program on your PATH, or its full path."),
            )
        })?;
    let mut command = super::program(&program);
    command.envs(variables);
    let words: Vec<String> = words.collect();
    let takes = words.iter().any(|word| word.contains(PROMPT));
    // No argument can hold a NUL. A changed file can.
    let given = prompt.replace('\0', "");
    command.args(words.iter().map(|word| word.replace(PROMPT, &given)));
    Ok((command, if takes { String::new() } else { prompt }))
}

/// Why it could not be started, where the prompt was too long for an argument.
pub(super) fn explain(error: io::Error) -> io::Error {
    const TOO_LONG_ON_WINDOWS: i32 = 206;
    if error.kind() == io::ErrorKind::ArgumentListTooLong
        || cfg!(windows) && error.raw_os_error() == Some(TOO_LONG_ON_WINDOWS)
    {
        return io::Error::other(
            "The changes are too long for an argument. Leave {prompt} out of the custom command in Settings → Git & Source Control, so that it reads them on standard input.",
        );
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_grouped_and_never_expanded() {
        let split = |line: &str| words(line).unwrap();
        assert_eq!(
            split(r#" ollama  run 'a b' "c 'd'"e '' $HOME ~/x *.md; a|b "#),
            [
                "ollama", "run", "a b", "c 'd'e", "", "$HOME", "~/x", "*.md;", "a|b"
            ]
        );
        assert!(split(" \t ").is_empty());
        assert!(words("say 'it").unwrap_err().to_string().contains("quote"));
        #[cfg(not(windows))]
        assert_eq!(
            split(r#"a\ b "say \"hi\"" 'c\d' end\"#),
            ["a b", "say \"hi\"", r"c\d", "end\\"]
        );
        #[cfg(windows)]
        assert_eq!(split(r#""C:\a b\c.exe" d\e"#), [r"C:\a b\c.exe", r"d\e"]);
    }

    #[test]
    fn only_a_program_on_the_path_or_with_a_full_path_is_started() {
        let error = |line: &str| plan(line, "P".into()).unwrap_err().to_string();
        assert!(error("").contains("is empty"));
        assert!(error("KEY=1").contains("is empty"));
        for name in ["./write.sh", "tools/write.sh", "ruca-no-such-program"] {
            assert!(error(name).contains(&format!("{name} was not found")));
        }
        let git = ruca_terminal::agents::find_program("git".as_ref()).unwrap();
        let full = format!("A=1 _b=x=y '{}' c=1 --with={{prompt}}!", git.display());
        let (command, stdin) = plan(&full, "{prompt}\0 here".into()).unwrap();
        assert_eq!(command.get_program(), git);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, ["c=1", "--with={prompt} here!"]);
        let set = |name: &str| command.get_envs().find(|(n, _)| *n == name).unwrap().1;
        assert_eq!(
            (set("A"), set("_b")),
            (Some("1".as_ref()), Some("x=y".as_ref()))
        );
        assert_eq!(stdin, "");
        let (command, stdin) = plan("git log", "P".into()).unwrap();
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["log"]);
        assert_eq!(stdin, "P");
    }

    #[cfg(unix)]
    #[test]
    fn a_command_of_the_user_s_own_writes_the_commit_message() -> io::Result<()> {
        use std::{fs, os::unix::fs::PermissionsExt};
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        // Not beside the repository it runs in.
        let program = root.path().join("write it");
        fs::write(
            &program,
            "#!/bin/sh\ngrep -c '^+two$'\nprintf '%s,' \"$TONE\" \"$#\"\nprintf %s \"$2\" | grep -c '^+two$'\ntrue\n",
        )?;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755))?;
        let repo = root.path().join("counted");
        fs::create_dir(&repo)?;
        fs::write(repo.join("file"), "two\n")?;
        for args in [&["init", "-q"][..], &["add", "."]] {
            assert!(
                Command::new("git")
                    .current_dir(&repo)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let app = h.state_mut();
        app.settings.source_control_agent = CHOICE.into();
        let mut write = |line: &str| {
            app.settings.source_control_command = line.into();
            super::super::write_message(&repo, &app.commit_agent().unwrap())
        };
        let line = format!("TONE=calm '{}' -m", program.display());
        assert_eq!(write(&line)?, "1\ncalm,1,0");
        assert_eq!(write(&format!("{line} {{prompt}}"))?, "0\ncalm,2,1");
        assert!(write("").unwrap_err().to_string().contains("is empty"));
        let failed = write("false").unwrap_err().to_string();
        assert_eq!(
            failed,
            "custom command could not write a message: exit status: 1"
        );
        // Claude is given no tools for one either.
        let claude = root.path().join("claude");
        fs::write(&claude, "#!/bin/sh\ncat >/dev/null\necho \"$*\"\n")?;
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o755))?;
        let agent = super::super::CommitAgent {
            id: "claude",
            program: claude,
            model: None,
            command: None,
            runs: Default::default(),
        };
        let said = super::super::write_message(&repo, &agent)?;
        assert!(
            said.ends_with("--tools  --permission-mode dontAsk"),
            "{said}"
        );
        // More than any system takes as arguments. On standard input it is no problem.
        let (long, stop) = (
            "x".repeat(8 << 20),
            std::sync::atomic::AtomicBool::new(false),
        );
        let mut run = |line: &str| {
            app.settings.source_control_command = line.into();
            let agent = app.commit_agent().unwrap();
            super::super::run_headless_until(&repo, &agent, &["-x"], long.clone(), "it", &stop)
        };
        let error = run("echo {prompt}").unwrap_err().to_string();
        assert!(error.contains("Leave {prompt} out"), "{error}");
        assert_eq!(run("wc -c")?.trim(), (8 << 20).to_string());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_run_ends_with_what_it_started_at_too_much_output_and_with_the_app() -> io::Result<()> {
        use std::{
            fs,
            time::{Duration, Instant},
        };
        let dir = tempfile::tempdir()?;
        let agent = |line: &str| super::super::CommitAgent {
            id: NAME,
            program: Default::default(),
            model: None,
            command: Some(line.to_owned()),
            runs: Default::default(),
        };
        let run = |agent: &super::super::CommitAgent| {
            super::super::run_headless(dir.path(), agent, &[], "P".into(), "a message")
        };
        let alive = |pid: &str| {
            // SAFETY: signal 0 only asks whether the process exists.
            unsafe { libc::kill(pid.trim().parse().unwrap(), 0) == 0 }
        };
        // Its child would keep the output open for minutes.
        let begun = Instant::now();
        let said = run(&agent("sh -c 'sleep 300 & echo $!'"))?;
        while alive(&said) {
            assert!(begun.elapsed() < Duration::from_secs(90));
            std::thread::sleep(Duration::from_millis(10));
        }
        // One that left the group is not found, but nobody waits for it either.
        if cfg!(target_os = "linux") {
            let said = run(&agent("sh -c 'setsid sleep 300 & echo $!; sleep 1'"))?;
            assert!(begun.elapsed() < Duration::from_secs(90) && alive(&said));
            // SAFETY: the process was started above.
            unsafe { libc::kill(said.trim().parse().unwrap(), libc::SIGKILL) };
        }
        let error = run(&agent("yes")).unwrap_err().to_string();
        assert_eq!(
            error,
            "custom command wrote far more than a message, so it was stopped."
        );

        let agent = agent("sh -c 'echo $$ >new; mv new pid; sleep 300'");
        let pid = dir.path().join("pid");
        std::thread::scope(|scope| {
            let ended = scope.spawn(|| run(&agent));
            while !pid.exists() {
                assert!(begun.elapsed() < Duration::from_secs(90));
                std::thread::sleep(Duration::from_millis(10));
            }
            agent.runs.finish();
            assert!(!alive(&fs::read_to_string(&pid).unwrap()));
            let error = ended.join().unwrap().unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        });
        fs::remove_file(&pid)?;
        assert!(run(&agent).is_err() && !pid.exists());
        Ok(())
    }
}
