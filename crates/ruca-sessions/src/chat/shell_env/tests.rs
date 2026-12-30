use super::*;

#[test]
fn only_whole_free_names_are_taken() {
    for name in ["API_TOKEN", "_x", "NODE_OPTIONS", "https_proxy"] {
        assert!(is_name(name) && !is_reserved(name), "{name}");
    }
    for name in ["", "1A", "A B", "A=B", "A-B", "É", "A\0B"] {
        assert!(!is_name(name), "{name:?}");
    }
    for name in [
        "PATH",
        "SSH_AUTH_SOCK",
        "RUCA_HOME",
        "ORCA_RUST_HOME",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "CLAUDE_CODE_SESSION_ID",
        "HOME",
    ] {
        assert!(is_reserved(name), "{name}");
    }
}

#[cfg(unix)]
#[test]
fn a_turn_gets_the_baseline_and_the_named_and_an_account_only_what_is_open() {
    let variables: Variables = [
        ("PATH", "/shell"),
        ("LANG", "ko_KR.UTF-8"),
        ("SSH_AUTH_SOCK", "/agent"),
        ("API_TOKEN", "secret"),
        ("OTHER_TOKEN", "other"),
        ("LD_PRELOAD", "/evil"),
        ("RUCA_HOME", "/elsewhere"),
    ]
    .map(|(name, value)| (name.to_owned(), value.into()))
    .into();
    // A settings file edited by hand can hold any name.
    let names = ["API_TOKEN", "RUCA_HOME", "PATH", "A=B", "MISSING"].map(str::to_owned);
    let got = |shared| {
        select(&variables, &names, shared)
            .into_iter()
            .map(|(k, v)| format!("{k}={}", v.display()))
            .collect::<Vec<_>>()
    };
    let open = ["LANG=ko_KR.UTF-8"];
    assert_eq!(got(false), open);
    let mut all = open.to_vec();
    all.push("API_TOKEN=secret");
    all.push("SSH_AUTH_SOCK=/agent");
    assert_eq!(got(true), all);
    let path = joined("/shell:relative:/both".as_ref(), "/both:/own".as_ref());
    assert_eq!(path.unwrap(), "/shell:/both:/own");
    assert_eq!(joined("relative".as_ref(), "".as_ref()), None);
}

#[cfg(unix)]
#[test]
fn an_agent_that_somebody_chose_for_ruca_wins_over_the_one_of_the_shell() {
    let socket = |shell: Option<&str>, own: Option<&str>| {
        let found = agent_socket(shell.map(OsString::from).as_ref(), own.map(OsString::from));
        found.map(|found| found.into_string().unwrap())
    };
    let theirs = Some("/shell".to_owned());
    assert_eq!(socket(Some("/shell"), None), theirs);
    assert_eq!(socket(Some("/shell"), Some("")), theirs);
    assert_eq!(socket(Some("/shell"), Some("/own")), None);
    assert_eq!(socket(None, Some("/own")), None);
    assert_eq!(socket(Some(""), None), None);
    // What every app from the Dock has.
    let system = "/private/tmp/com.apple.launchd.AbCdEfGhIj/Listeners";
    assert_eq!(socket(Some("/shell"), Some(system)), theirs);
    assert_eq!(socket(None, Some(system)), None);
}

#[cfg(unix)]
mod shells {
    use super::*;

    /// A fake login shell: `profile` runs, then the command Ruca gave it.
    fn run(profile: &str, limit: u64) -> io::Result<(Result<Variables, &'static str>, Duration)> {
        let root = tempfile::tempdir()?;
        let shell = root.path().join("shell");
        fs::write(
            &shell,
            format!("#!/bin/sh\n[ \"$1\" = -ilc ] || exit 9\n{profile}\neval \"$2\"\n"),
        )?;
        crate::program::executable(&shell)?;
        let started = Instant::now();
        let found = capture(&shell, Duration::from_secs(limit));
        Ok((found, started.elapsed()))
    }

    #[test]
    fn a_profile_that_prints_asks_and_leaves_a_program_is_still_read() -> io::Result<()> {
        let profile = "echo Welcome; echo oops >&2; read answer; (exec 0</dev/tty) 2>/dev/null && export HAS_TTY=1
            sleep 60 & export API_TOKEN='two
lines=ok'";
        let (found, _) = run(profile, 90)?;
        let found = found.unwrap();
        assert_eq!(found["API_TOKEN"], "two\nlines=ok");
        assert!(!found.contains_key("HAS_TTY"));
        Ok(())
    }

    #[test]
    fn a_shell_that_fails_floods_or_hangs_is_stopped_and_named() -> io::Result<()> {
        let missing = capture(Path::new("/nonexistent/shell"), LIMIT);
        assert!(missing.unwrap_err().contains("could not be started"));
        assert!(run("exit 1", 90)?.0.unwrap_err().contains("ended before"));
        assert!(run("yes", 90)?.0.unwrap_err().contains("too much"));
        assert_eq!(LIMIT, Duration::from_secs(10), "as the message says");
        let (hung, took) = run("exec sleep 600", 1)?;
        assert!(hung.unwrap_err().contains("did not finish"));
        assert!(took < Duration::from_secs(60), "{took:?}");
        Ok(())
    }
}

#[test]
fn the_shell_listing_keeps_newlines_and_equals_and_skips_non_names() {
    let data = "Welcome!\0RUCA_ENV_START\0Path=one\0WORD=첫\n말=둘\0A B=no\0EMPTY=\0\0RUCA_ENV_END\0ignored";
    let vars = parse(data.as_bytes()).unwrap();
    assert_eq!(vars.len(), 3);
    assert_eq!(vars["WORD"], "첫\n말=둘");
    assert_eq!(vars["EMPTY"], "");
    assert_eq!(lookup(&vars, "Path").unwrap(), "one");
    #[cfg(windows)]
    for name in ["pAth", "ruca_home", "SystemRoot", "Codex_Home", "comspec"] {
        assert!(is_reserved(name));
    }
}
