//! What the login shell says holds for a whole process, so each test here runs alone in one of its
//! own, with a fake shell and nothing of the user's.
use super::*;
use ruca_workspace::formatter::Formatter;
use std::{fs, io, os::unix::fs::PermissionsExt, process::Stdio, time::Duration};

const HERE: &str = "RUCA_LOGIN_PATH_TEST";

pub(crate) struct Alone {
    pub root: PathBuf,
}

/// Runs the test `name` once more in such a process, and gives it what it needs there. None to
/// the one that asked, once that has passed.
pub(crate) fn alone(name: &str) -> io::Result<Option<Alone>> {
    if let Some(root) = env::var_os(HERE) {
        return Ok(Some(Alone { root: root.into() }));
    }
    let temp = tempfile::tempdir()?;
    let alone = Alone {
        root: temp.path().canonicalize()?,
    };
    fs::create_dir(alone.root.join("home"))?;
    fs::create_dir(alone.root.join("shell-bin"))?;
    // Relative and empty entries lead into the project, whose own folder is named too.
    let shell = alone.program(
        "shell",
        r#"#!/bin/sh
[ "$1" = -ilc ] || exit 0
while [ ! -e "$RUCA_LOGIN_PATH_TEST/gate" ]; do sleep 0.05; done
export PATH="bin::$RUCA_LOGIN_PATH_TEST/project/bin:$RUCA_LOGIN_PATH_TEST/shell-bin"
eval "$2"
"#,
    )?;
    let home = alone.root.join("home");
    let output = Command::new(env::current_exe()?)
        .args(["--exact", name, "--nocapture"])
        .env(HERE, &alone.root)
        .env("SHELL", shell)
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("RUCA_HOME", alone.root.join("profile"))
        .env("GIT_CONFIG_GLOBAL", home.join("gitconfig"))
        .current_dir(&alone.root)
        .stdin(Stdio::null())
        .output()?;
    let said = [output.stdout, output.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    assert!(output.status.success(), "{said}");
    assert!(said.contains("1 passed"), "no test has this name: {said}");
    Ok(None)
}

impl Alone {
    /// A program that ran once without arguments: macOS checks it then, which can take longer
    /// than Ruca waits. A copy, as another test can still have the written file open.
    pub fn program(&self, name: &str, script: &str) -> io::Result<PathBuf> {
        let (path, written) = (self.root.join(name), self.root.join("written"));
        fs::write(&written, script)?;
        fs::set_permissions(&written, fs::Permissions::from_mode(0o755))?;
        assert!(
            Command::new("/bin/cp")
                .arg(&written)
                .arg(&path)
                .status()?
                .success()
        );
        Command::new(&path).stdin(Stdio::null()).output()?;
        Ok(path)
    }

    /// Programs of these names in the project's own folder, which must not run.
    pub fn plant(&self, names: &[&str]) -> io::Result<()> {
        fs::create_dir_all(self.root.join("project/bin"))?;
        for name in names {
            let script = "#!/bin/sh\n: >\"$RUCA_LOGIN_PATH_TEST/planted\"\n";
            let path = self.root.join("project/bin").join(name);
            fs::write(&path, script)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    }

    pub fn nothing_planted_ran(&self) {
        assert!(!self.root.join("planted").exists());
    }

    /// Lets the login shell end.
    pub fn open_gate(&self) -> io::Result<()> {
        assert!(is_read_now());
        fs::write(self.root.join("gate"), "")
    }
}

#[test]
fn a_formatter_is_run_by_the_program_that_only_the_login_shell_finds() -> io::Result<()> {
    let name =
        "login_path::tests::a_formatter_is_run_by_the_program_that_only_the_login_shell_finds";
    let Some(alone) = alone(name)? else {
        return Ok(());
    };
    // As Prettier is a script that `node` runs.
    let node = "#!/bin/sh\n[ -n \"$1\" ] || exit 0\nexec tr a-z A-Z\n";
    alone.program("shell-bin/ruca-node", node)?;
    alone.plant(&["ruca-node"])?;
    let pretty = alone.program("pretty", "#!/usr/bin/env ruca-node\n")?;
    let config = Formatter::selected(&pretty, vec![], vec!["*.txt".into()])?;
    let workspace = alone.root.join("project");
    shell_env::read(|| {});
    let run = || {
        let (config, workspace) = (config.clone(), workspace.clone());
        std::thread::spawn(move || {
            crate::format::format(&config, &workspace, Path::new("a.txt"), "hello\n")
        })
    };
    let first = run();
    std::thread::sleep(Duration::from_millis(500));
    assert!(!first.is_finished(), "it waits for the login shell");
    alone.open_gate()?;
    assert_eq!(first.join().unwrap()?.as_deref(), Some("HELLO\n"));
    // One that is replaced while it waits is not run.
    fs::remove_file(alone.root.join("gate"))?;
    shell_env::read(|| {});
    let second = run();
    std::thread::sleep(Duration::from_millis(500));
    alone.program("pretty", "#!/bin/sh\ncat\n")?;
    alone.open_gate()?;
    let why = second.join().unwrap().unwrap_err().to_string();
    assert!(why.contains("not the program that was chosen"), "{why}");
    alone.nothing_planted_ran();
    Ok(())
}

#[test]
fn only_a_repository_that_does_not_hold_the_home_folder_loses_its_programs() -> io::Result<()> {
    let name = "login_path::tests::only_a_repository_that_does_not_hold_the_home_folder_loses_its_programs";
    let Some(alone) = alone(name)? else {
        return Ok(());
    };
    alone.program("shell-bin/mine", "#!/bin/sh\n")?;
    alone.plant(&["mine", "theirs"])?;
    shell_env::read(|| {});
    alone.open_gate()?;
    assert!(shell_env::settle());
    let mine = Some(alone.root.join("shell-bin/mine"));
    let project = alone.root.join("project");
    assert_eq!(find("mine", &project), mine);
    assert_eq!(find("theirs", &project), None);
    // A file in a folder of a repository.
    fs::create_dir(project.join(".git"))?;
    fs::write(project.join("notes"), "")?;
    assert_eq!(find("theirs", &project.join("notes")), None);
    // As with dotfiles, where the user's programs are in the repository as well.
    fs::create_dir(alone.root.join(".git"))?;
    let plain = alone.root.join("plain");
    fs::create_dir(&plain)?;
    assert_eq!(find("theirs", &plain), Some(project.join("bin/theirs")));
    Ok(())
}
