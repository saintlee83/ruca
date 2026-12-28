use ruca_workspace::index::remote::{
    Bring, Online, Operation, PULL_DIVERGED, Target, transfer, transfer_online,
};
use std::{
    fs, io,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(path)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn repository() -> io::Result<tempfile::TempDir> {
    let repo = tempfile::tempdir()?;
    let path = repo.path();
    git(path, &["init", "-q", "-b", "main"]);
    fs::write(path.join("file"), "base\n")?;
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "base"]);
    git(path, &["switch", "-qc", "upstream"]);
    fs::write(path.join("file"), "remote\n")?;
    git(path, &["commit", "-qam", "upstream"]);
    git(path, &["switch", "-q", "main"]);
    // The tracking remote is ".". This exercises a real pull without a server.
    git(path, &["branch", "--set-upstream-to=upstream"]);
    Ok(repo)
}

const UPDATE: Operation = Operation::Update(Bring::Configured);

/// The pull of the command line, and the one of the window that can be stopped.
const PULLS: [fn(&Path) -> io::Result<Target>; 2] = [
    |path| transfer(path, Operation::Pull { ff_only: true }, None, None),
    |path| transfer_online(path, UPDATE, None, None, Some(&Online::default())),
];

#[test]
fn divergent_pull_reports_policy_without_merging_rebasing_or_changing_config() -> io::Result<()> {
    let repo = repository()?;
    let path = repo.path();
    fs::write(path.join("local"), "local\n")?;
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "local"]);
    let checked_out = fs::read(path.join("file"))?;
    let snapshot = || {
        (
            git(path, &["rev-parse", "HEAD"]),
            git(path, &["ls-files", "--stage"]),
            git(path, &["status", "--porcelain"]),
            fs::read(path.join(".git/config")).unwrap(),
        )
    };
    for policy in [None, Some("true"), Some("false")] {
        if let Some(value) = policy {
            git(path, &["config", "pull.rebase", value]);
        }
        let before = snapshot();
        // The one of the window does what the setting says.
        for pull in PULLS.iter().take(if policy.is_none() { 2 } else { 1 }) {
            let error = pull(path).err().unwrap();
            assert_eq!(error.to_string(), PULL_DIVERGED);
        }
        assert_eq!(snapshot(), before);
        assert_eq!(fs::read(path.join("file"))?, checked_out);
        assert!(!path.join(".git/MERGE_HEAD").exists());
        assert!(!path.join(".git/rebase-merge").exists());
    }
    Ok(())
}

#[test]
fn a_dirty_fast_forward_reports_a_regular_failure_and_a_clean_one_advances() -> io::Result<()> {
    let repo = repository()?;
    let path = repo.path();
    for pull in PULLS {
        fs::write(path.join("file"), "editing\n")?;
        let error = pull(path).err().unwrap().to_string();
        let first =
            "Files with uncommitted changes are in the way. Commit or discard them first.\n\n";
        assert!(error.starts_with(first), "{error}");
        assert!(error.contains("\n\tfile\n") && !error.contains("editing"));
        assert_eq!(fs::read_to_string(path.join("file"))?, "editing\n");
        // Restore the exact checkout and index stat data, including Git's
        // configured line-ending conversion, before testing the clean pull.
        git(path, &["restore", "--worktree", "--", "file"]);
        assert_eq!(git(path, &["status", "--porcelain"]), "");
        pull(path)?;
        assert_eq!(
            git(path, &["rev-parse", "HEAD"]),
            git(path, &["rev-parse", "upstream"])
        );
        assert_eq!(git(path, &["status", "--porcelain"]), "");
        git(path, &["reset", "-q", "--hard", "HEAD~1"]);
    }
    Ok(())
}

#[test]
fn a_pull_puts_local_edits_aside_where_the_configuration_says_so() -> io::Result<()> {
    let repo = repository()?;
    let path = repo.path();
    git(path, &["config", "core.autocrlf", "false"]);
    let text = |first: &str, last: &str| format!("{first}\n\n\n\n\n\n{last}\n");
    let file = path.join("file");
    fs::write(&file, text("base", "end"))?;
    git(path, &["commit", "-qam", "longer"]);
    git(path, &["switch", "-qC", "upstream"]);
    fs::write(&file, text("remote", "end"))?;
    git(path, &["commit", "-qam", "upstream"]);
    git(path, &["switch", "-q", "main"]);
    git(path, &["config", "rebase.autoStash", "true"]);
    // A user can allow no remote that is a folder. This repository itself is none.
    git(path, &["config", "protocol.file.allow", "never"]);
    for (key, value) in [("pull.rebase", "true"), ("branch.main.rebase", "merges")] {
        git(path, &["config", key, value]);
        for pull in PULLS {
            fs::write(&file, text("base", "mine"))?;
            pull(path)?;
            assert_eq!(fs::read_to_string(&file)?, text("remote", "mine"), "{key}");
            assert_eq!(git(path, &["stash", "list"]), "");
            git(path, &["reset", "-q", "--hard", "HEAD~1"]);
        }
        git(path, &["config", "--unset", key]);
    }
    Ok(())
}

#[test]
fn a_server_that_never_answers_can_be_left_and_nothing_has_changed() -> io::Result<()> {
    let repo = repository()?;
    let path = repo.path();
    let address = "git@example.invalid:owner/repo.git";
    git(path, &["remote", "add", "origin", address]);
    git(path, &["config", "ssh.variant", "simple"]);
    // SSH is played by a shell that is known, as a new program is looked at for long on macOS.
    let ssh = "sh -c 'sleep 300' ssh";
    git(path, &["config", "core.sshCommand", ssh]);
    let refs = || git(path, &["for-each-ref"]);
    let before = refs();
    let push = Operation::Push {
        force_with_lease: false,
    };
    for (operation, told) in [
        (Operation::Fetch, "The fetch was stopped."),
        (UPDATE, "The pull was stopped while it was fetching."),
        (push, "The push was stopped. main on origin is as it was"),
    ] {
        let online = Online::default();
        let asked = Instant::now();
        let error = std::thread::scope(|scope| {
            let run = || transfer_online(path, operation, Some("origin"), None, Some(&online));
            let run = scope.spawn(run);
            while online.work().is_none() {
                assert!(asked.elapsed() < Duration::from_secs(90));
                std::thread::sleep(Duration::from_millis(5));
            }
            online.stop();
            run.join().unwrap().err().unwrap()
        });
        assert!(asked.elapsed() < Duration::from_secs(120));
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(error.to_string().starts_with(told), "{error}");
        assert!(online.work().is_none());
        assert_eq!(refs(), before);
        assert_eq!(git(path, &["status", "--porcelain"]), "");
        // What comes after it does not begin.
        let next = transfer_online(path, push, Some("origin"), None, Some(&online));
        assert_eq!(next.err().unwrap().kind(), io::ErrorKind::Interrupted);
    }
    Ok(())
}
