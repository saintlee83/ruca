//! A stand-in for `gh` signs the window in, and nothing else of Ruca.
#![cfg(unix)]
use ruca_workspace::{
    Store,
    accounts::gh_sign_in,
    github::{push_create, sign_in_helps},
};
use std::{
    collections::BTreeMap, env, ffi::OsString, fs, io, path::Path, process::Command, sync::Mutex,
    thread,
};

#[path = "../../ruca-sessions/tests/fixtures/program.rs"]
mod program;

const FIXTURE: &str = "RUCA_GH_SIGN_IN_FIXTURE";
static SHELL: Mutex<BTreeMap<&str, OsString>> = Mutex::new(BTreeMap::new());

fn shell(name: &str) -> Option<OsString> {
    SHELL.lock().unwrap().get(name).cloned()
}

#[test]
fn the_window_uses_the_login_of_gh_and_keeps_its_token_to_itself() -> io::Result<()> {
    if env::var_os(FIXTURE).is_some() {
        return exercise(&env::current_dir()?);
    }
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    for dir in ["bin", "config", "app", "tools"] {
        fs::create_dir(home.join(dir))?;
    }
    // This computer's own `gh` must not be found: it has a keychain, whatever the home folder.
    let path = env::var_os("PATH").unwrap_or_default();
    let mut found = env::split_paths(&path).map(|dir| dir.join("git"));
    let git = found.find(|git| git.is_file()).expect("Git is installed");
    std::os::unix::fs::symlink(git, home.join("tools/git"))?;
    let gh = home.join("bin/gh");
    fs::write(
        &gh,
        "#!/bin/sh\necho x >> \"$HOME/starts\"\n/usr/bin/env > \"$HOME/env\"\n[ \"$*\" = 'auth token --hostname github.com' ] || exit 2\nexec /bin/cat \"$HOME/token\"\n",
    )?;
    program::executable(&gh)?;
    // macOS checks a new script before its first run, which can take longer than Ruca waits.
    let _ = Command::new(&gh).env("HOME", &home).output()?;
    fs::remove_file(home.join("starts"))?;
    let output = Command::new(env::current_exe()?)
        .args([
            "--exact",
            "the_window_uses_the_login_of_gh_and_keeps_its_token_to_itself",
            "--nocapture",
        ])
        .current_dir(&home)
        .env_clear()
        .env(FIXTURE, "1")
        .env("HOME", &home)
        .env("RUCA_HOME", home.join("profile"))
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("PATH", home.join("tools"))
        .env("NOT_FOR_GH", "n0t-for-gh")
        // A company's token, which must not get to github.com.
        .env("GH_HOST", "acme.ghe.com")
        .env("GH_TOKEN", "s3cret-company")
        .output()?;
    let said = [output.stdout, output.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    assert!(output.status.success(), "{said}");
    assert!(!said.contains("s3cret"));
    Ok(())
}

fn exercise(home: &Path) -> io::Result<()> {
    let app = home.join("app");
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["remote", "add", "origin", "https://github.com/acme/app.git"],
    ] {
        let done = Command::new("git").args(args).current_dir(&app).status()?;
        assert!(done.success());
    }
    let store = Store::open_default()?;
    store.add(&app)?;
    let token = || push_create::Repository::origin(&app).map(|found| found.token);
    let starts = || {
        let starts = fs::read_to_string(home.join("starts")).unwrap_or_default();
        starts.lines().count()
    };
    let create = || {
        let repository = push_create::Repository::origin(&app).unwrap();
        push_create::prepare(&app, &repository).err().unwrap()
    };
    let sign_in = |hosts: &str, token: Option<&str>| {
        match token {
            Some(token) => fs::write(home.join("token"), format!("{token}\n"))?,
            None => fs::remove_file(home.join("token"))?,
        }
        fs::write(home.join("config/hosts.yml"), hosts)
    };
    sign_in("github.com:\n    user: alice\n", Some("s3cret-1"))?;
    let set = |name, value: &Path| SHELL.lock().unwrap().insert(name, value.into());
    // As in the host and the command line: a paired device decides there, or an agent.
    set("PATH", &home.join("bin"));
    set("GH_CONFIG_DIR", &home.join("config"));
    assert_eq!(token()?, None);
    assert!(create().to_string().contains("ruca account"));
    assert!(gh_sign_in::logins().is_empty() && gh_sign_in::sign_in(&store).is_err());
    assert_eq!(starts(), 0);

    gh_sign_in::use_in_window(shell);
    // Requests at the same time wait for one answer.
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| assert_eq!(token().unwrap().as_deref(), Some("s3cret-1")));
        }
    });
    assert_eq!(starts(), 1);
    assert_eq!(gh_sign_in::describe(&store, None)?, "GitHub CLI · alice");
    let given = fs::read_to_string(home.join("env"))?;
    assert!(given.contains(&format!("GH_CONFIG_DIR={}/config\n", home.display())));
    assert!(given.contains("GH_PROMPT_DISABLED=1\n"));
    assert!(!given.contains("n0t-for-gh") && !given.contains("s3cret"));

    // Another login becomes the active one in a terminal.
    let two = "github.com:\n    users:\n        alice:\n        bob:\n    user: bob\n";
    sign_in(two, Some("s3cret-22"))?;
    assert_eq!(token()?.as_deref(), Some("s3cret-22"));
    assert_eq!(gh_sign_in::logins(), ["bob", "alice"]);
    assert_eq!(starts(), 2);

    // Signed out.
    sign_in("{}\n", None)?;
    assert_eq!(token()?, None);
    let error = create();
    assert_eq!(
        error.to_string(),
        "Sign in to GitHub to create a pull request: run gh auth login in a terminal, or set GH_TOKEN or GITHUB_TOKEN."
    );
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(sign_in_helps(&error));
    assert_eq!(starts(), 3);
    let (argv, variables) = gh_sign_in::sign_in(&store)?;
    let gh = home.join("bin/gh");
    assert_eq!(argv[0], gh.as_os_str());
    assert_eq!(argv[1..], ["auth", "login", "--hostname", "github.com"]);
    // The terminal's `gh` writes where Ruca reads, and refuses a login beside a token.
    let config = home.join("config").into_os_string();
    let expected = [("GH_CONFIG_DIR", config), ("GH_TOKEN", "".into())];
    assert_eq!(
        variables,
        expected.map(|(name, value)| (name.into(), value))
    );

    // What the user set goes first, unless it is for a company's host.
    set("GH_TOKEN", Path::new("s3cret-shell"));
    assert_eq!(token()?.as_deref(), Some("s3cret-shell"));
    assert_eq!(
        gh_sign_in::describe(&store, None)?,
        "GH_TOKEN of your login shell"
    );
    // The company's, whose host only this process knows.
    set("GH_TOKEN", Path::new("s3cret-company"));
    assert_eq!(token()?, None);
    set("GH_TOKEN", Path::new("s3cret-shell"));
    set("GH_HOST", Path::new("acme.ghe.com"));
    assert_eq!(token()?, None);
    assert_eq!(starts(), 3);

    // A project with the `gh` in it, whatever the PATH says.
    let copied = app.join("gh");
    fs::copy(&gh, &copied)?;
    fs::write(home.join("token"), "s3cret-planted\n")?;
    fs::write(home.join("config/hosts.yml"), "changed: {}\n")?;
    set("PATH", &app);
    assert_eq!(token()?, None);
    assert_eq!(starts(), 3);

    assert!(!holds_a_token(&home.join("profile"))?);
    assert!(!holds_a_token(&app)?);
    Ok(())
}

fn holds_a_token(folder: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        let found = if path.is_dir() {
            holds_a_token(&path)?
        } else {
            let bytes = fs::read(&path)?;
            bytes.windows(6).any(|part| part == b"s3cret")
        };
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}
