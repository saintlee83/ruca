//! `ruca` in terminals and agents, through the real command line and workers, in a stand-in app.
#![cfg(unix)]
use ruca_sessions::{
    Store, agent_report,
    chat::{
        Provider,
        schedule::{
            Options, Precheck,
            local::{Save, Target, Timing},
        },
    },
};
use serde_json::Value;
use std::{
    fs, io,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[path = "fixtures/program.rs"]
mod program;

/// What a shell finds: its PATH, `ruca`, what that of the variable says, and `ruca-session`.
const FOUND: &str = r#"found() {
    echo "$PATH|$(command -v ruca)|$([ -z "$RUCA_CLI_COMMAND" ] || "$RUCA_CLI_COMMAND" it)|$(command -v ruca-session)"
}"#;

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

fn script(path: &Path, text: &str) -> io::Result<()> {
    fs::write(path, format!("#!/bin/sh\n{text}\n"))?;
    program::executable(path)
}

fn fixture() -> io::Result<Fixture> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    // As the Mac's `Application Support`.
    for folder in ["app", "bin", "my home"] {
        fs::create_dir(root.join(folder))?;
    }
    fs::copy(
        env!("CARGO_BIN_EXE_ruca-session"),
        root.join("app/ruca-session"),
    )?;
    program::executable(root.join("app/ruca-session"))?;
    script(&root.join("app/ruca"), r#"echo "own $*""#)?;
    let shell =
        format!(r#"{FOUND}; . "$HOME/profile.sh"; found > "$OUT.tmp"; mv "$OUT.tmp" "$OUT""#);
    script(&root.join("shell"), &shell)?;
    // An automation's terminal goes by its folder too, so all of them write to one file.
    let claude = format!(
        r#"{FOUND}
[ "$1" != --version ] || {{ echo '2.1.400 (Claude Code)'; exit; }}
[ -t 0 ] || cat > /dev/null
found > "$HOME/agent.tmp"; mv "$HOME/agent.tmp" "$HOME/agent"
[ ! -t 0 ] || exit 0
echo '{{"type":"result","subtype":"success","is_error":false,"session_id":"11111111-1111-4111-8111-111111111111","result":"ok"}}'"#
    );
    script(&root.join("bin/claude"), &claude)?;
    Ok(Fixture { _temp: temp, root })
}

impl Fixture {
    fn home(&self) -> PathBuf {
        self.root.join("my home")
    }

    fn profile(&self) -> PathBuf {
        self.home().join("profile")
    }

    fn path(&self) -> String {
        format!("{}/bin:/usr/bin:/bin", self.root.display())
    }

    fn cli(&self, path: &str, out: &Path, args: &[&str]) -> String {
        let output = Command::new(self.root.join("app/ruca-session"))
            .current_dir(&self.root)
            .env_clear()
            .env("HOME", self.home())
            .env("RUCA_HOME", self.profile())
            .env("PATH", path)
            .env("OUT", out)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// What a shell with `profile` finds in a terminal of Ruca.
    fn terminal(&self, path: &str, profile: &str) -> io::Result<String> {
        fs::write(self.home().join("profile.sh"), profile)?;
        let out = self.root.join("terminal");
        let shell = self.root.join("shell");
        self.cli(path, &out, &["start", "--", shell.to_str().unwrap()]);
        taken(&out)
    }

    fn run(&self, args: &[&str]) -> String {
        self.cli(&self.path(), Path::new("unused"), args)
    }

    /// Of every agent, a script or terminal: the folder is last, and `ruca-session` is not found.
    fn expected(&self) -> String {
        let own = self.profile().join("bin");
        format!("{}:{1}|{1}/ruca|own it|\n", self.path(), own.display())
    }
}

/// The content of a file that is written in the background, once.
fn taken(path: &Path) -> io::Result<String> {
    let until = Instant::now() + Duration::from_secs(90);
    while !path.exists() {
        assert!(Instant::now() < until, "nothing came to {}", path.display());
        thread::sleep(Duration::from_millis(20));
    }
    let text = fs::read_to_string(path)?;
    fs::remove_file(path)?;
    Ok(text)
}

#[test]
fn a_terminal_finds_ruca_last_and_by_the_variable_whatever_its_profile_does() -> io::Result<()> {
    let f = fixture()?;
    let path = f.path();
    assert_eq!(f.terminal(&path, "")?, f.expected());
    // As in a terminal of Ruca, and as macOS's `path_helper`, which puts the system's in front.
    let own = f.profile().join("bin");
    let nested = format!("{}/bin:{}:/usr/bin:/bin", f.root.display(), own.display());
    assert_eq!(f.terminal(&nested, "")?, f.expected());
    let helped = f.terminal(&path, r#"PATH="/usr/local/bin:$PATH""#)?;
    assert_eq!(helped, format!("/usr/local/bin:{}", f.expected()));

    // One that sets it anew has only the variable.
    let reset = f.terminal(&path, "PATH=/usr/bin:/bin; export PATH")?;
    assert_eq!(reset, "/usr/bin:/bin||own it|\n");

    // As the Linux packages, whose links in /usr/bin are not doubled.
    fs::create_dir(f.root.join("links"))?;
    symlink("../app/ruca", f.root.join("links/ruca"))?;
    let linked = format!("{path}:{}/links", f.root.display());
    let there = format!("{linked}|{}/links/ruca|own it|\n", f.root.display());
    assert_eq!(f.terminal(&linked, "")?, there);

    // The user's own `ruca` stays the one they find.
    script(&f.root.join("bin/ruca"), "echo theirs")?;
    let theirs = f.expected().replace(
        &format!("|{}/ruca|", own.display()),
        &format!("|{}/bin/ruca|", f.root.display()),
    );
    assert_eq!(f.terminal(&path, "")?, theirs);
    fs::remove_file(f.root.join("bin/ruca"))?;

    // An update puts another app in the same place, and an AppImage comes back in another one.
    fs::write(f.root.join("app/ruca"), "#!/bin/sh\necho new\n")?;
    program::executable(f.root.join("app/ruca"))?;
    let new = f.expected().replace("own it", "new");
    assert_eq!(f.terminal(&path, "")?, new);
    fs::rename(f.root.join("app"), f.root.join("moved"))?;
    assert!(!own.join("ruca").exists());
    symlink("moved", f.root.join("app"))?;
    assert_eq!(f.terminal(&path, "")?, new);

    // Without the command nothing is promised.
    fs::remove_file(f.root.join("moved/ruca"))?;
    assert_eq!(f.terminal(&path, "")?, format!("{path}|||\n"));
    Ok(())
}

#[test]
fn chats_bots_and_automations_find_ruca_and_a_task_handed_over_does_not() -> io::Result<()> {
    let f = fixture()?;
    let agent = f.home().join("agent");
    let register = |name: &str| {
        let named = ["--name", name, "--purpose", "Test"];
        f.run(&[&["bot", "register", "--provider", "claude"][..], &named].concat())
    };

    let chat = f.run(&["chat", "new", "--provider", "claude"]);
    f.run(&["chat", "send", &chat, "--prompt", "Go", "--wait"]);
    assert_eq!(taken(&agent)?, f.expected());
    // Its row in the history names a command that works in any terminal.
    let rows: Value = serde_json::from_str(&f.run(&["chat", "vault-list"]))?;
    let resume = format!("{}/app/ruca-session chat send {chat}", f.root.display());
    assert_eq!(rows["sessions"][0]["resumeCommand"], resume);

    let (bot, other) = (register("One"), register("Two"));
    let task = f.run(&["bot", "run", &bot, "--prompt", "Go", "--wait"]);
    assert_eq!(taken(&agent)?, f.expected());

    f.run(&[
        "bot",
        "save-prompt",
        &other,
        "--name",
        "go",
        "--prompt",
        "Go",
    ]);
    f.run(&["bot", "allow-handoff", "--from", &bot, "--to", &other]);
    let task: Value = serde_json::from_str(&task)?;
    let parent = task["chat"].as_str().unwrap();
    let request = ruca_sessions::Uuid::new_v4().to_string();
    let from = ["bot", "send", "--from", &bot, "--parent", parent];
    let to = ["--to", &other, "--saved", "go", "--wait"];
    f.run(&[&from[..], &to, &["--request-id", &request]].concat());
    assert_eq!(taken(&agent)?, format!("{}|||\n", f.path()));

    // With its check before, and in a terminal.
    agent_report::set_script(&f.profile(), true)?;
    let store = Store::at(&f.profile())?;
    let chats = store.chats()?;
    let check = f.home().join("check");
    let command =
        format!(r#"{FOUND}; found > "$HOME/check.tmp"; mv "$HOME/check.tmp" "$HOME/check""#);
    for terminal in [false, true] {
        let job = chats.save_schedule(
            Save::Create { enabled: true },
            Target::Workspace {
                cwd: &f.root,
                provider: Provider::Claude,
            },
            "Audit",
            "Audit",
            Timing::Interval(3600),
            Some(Options {
                terminal,
                precheck: Some(Precheck {
                    command: command.clone(),
                    timeout_seconds: 60,
                }),
                ..Default::default()
            }),
        )?;
        rusqlite::Connection::open(f.profile().join("sessions/chats.sqlite3"))
            .and_then(|db| {
                let due = "UPDATE bot_schedules SET next_ms=unixepoch()*1000 WHERE id=?";
                db.execute(due, [job.id.to_string()])
            })
            .map_err(io::Error::other)?;
        f.run(&["scheduler", "--once"]);
        assert_eq!(taken(&check)?, f.expected());
        assert_eq!(taken(&agent)?, f.expected(), "in a terminal: {terminal}");
    }

    Ok(())
}
