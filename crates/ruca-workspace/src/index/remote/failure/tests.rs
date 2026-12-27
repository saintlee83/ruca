use super::*;
use crate::index::remote::{Operation, Target, transfer};
use std::path::PathBuf;

fn told(args: &[&str], text: &str, hook: bool) -> Failure {
    let text = redact::tidy(text);
    explain(args, ExitStatus::default(), &text, false, || hook)
}

#[test]
fn git_s_own_lines_name_the_reason_and_nothing_else_does() {
    use Reason::*;
    const PUSH: &[&str] = &["push"];
    const FETCH: &[&str] = &["fetch"];
    const PULL: &[&str] = &["pull", "--ff-only"];
    let refused = "To https://git.example/r.git\n ! [remote rejected] HEAD -> main";
    let rejected = "To https://git.example/r.git\n ! [rejected]        HEAD -> main";
    let ended = "error: failed to push some refs to 'https://git.example/r.git'";
    let unread = "fatal: Could not read from remote repository.\n\nPlease make sure you have the correct access rights\nand the repository exists.";
    for (args, text, reason) in [
        (PUSH, format!("{rejected} (fetch first)\n{ended}\nhint: x\nhint: y"), Ahead),
        (PUSH, format!("{rejected} (non-fast-forward)\n{ended}"), Ahead),
        (PUSH, format!("{rejected} (stale info)\n{ended}"), Moved),
        (PUSH, format!("remote: error: GH006: Protected branch update failed.\n{refused} (protected branch hook declined)\n{ended}"), Protected),
        (PUSH, format!("remote: GitLab: You are not allowed to push code to protected branches on this project.\n{refused} (pre-receive hook declined)\n{ended}"), Protected),
        (PUSH, format!("remote: Gitea: Not allowed to push to protected branch main\n{refused} (pre-receive hook declined)\n{ended}"), Protected),
        (PUSH, format!("remote: error: GH013: Repository rule violations found for refs/heads/main.\n{refused} (push declined due to repository rule violations)\n{ended}"), Rules),
        (PUSH, format!("remote: error: GH001: Large files detected.\n{refused} (pre-receive hook declined)\n{ended}"), TooLarge),
        (PUSH, format!("remote: GitLab: You are attempting to check in one or more blobs which exceed the 100.0MiB limit:\n{refused} (pre-receive hook declined)\n{ended}"), TooLarge),
        // GitHub only warns of this one, and refuses for another reason.
        (PUSH, format!("remote: warning: File a is 60.00 MB; this is larger than GitHub's recommended maximum file size of 50.00 MB\nremote: warning: GH001: Large files detected.\nremote: error: GH006: Protected branch update failed.\n{refused} (protected branch hook declined)\n{ended}"), Protected),
        (PUSH, format!("remote: warning: GH001: Large files detected.\n{refused} (failed)\n{ended}"), Refused),
        (PUSH, format!("{refused} (cannot lock ref 'refs/heads/main' (x))\n{ended}"), Refused),
        // Words of a hook that passed.
        (PUSH, format!("Permission denied (publickey).\nCONFLICT (content)\n{refused} (hook declined)\n{ended}"), Refused),
        (PUSH, format!("Permission denied (publickey).\nfatal: from the hook\na\nb\nc\nd\n{ended}"), Hook),
        // It pushed or fetched something else, in vain.
        (PUSH, format!("{rejected} (fetch first)\nerror: failed to push some refs to 'mirror'\nhint: x\n{ended}"), Hook),
        (PUSH, format!("From mirror\n ! [rejected]        main -> main  (non-fast-forward)\n{ended}"), Hook),
        (FETCH, format!("No ED25519 host key is known for git.example and you have requested strict checking.\r\nHost key verification failed.\r\n{unread}"), HostKey),
        (FETCH, format!("@@@\n@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\n@@@\nHost key verification failed.\n{unread}"), OtherKey),
        // The user has SSH go on with another key.
        (PUSH, format!("@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\nalice@git.example: Permission denied (publickey).\n{unread}"), OtherKey),
        (FETCH, format!("alice@git.example: Permission denied (publickey).\r\n{unread}"), Access),
        (PUSH, format!("ERROR: Permission to o/r.git denied to alice.\n{unread}"), Access),
        (FETCH, "remote: Invalid username or token.\nfatal: Authentication failed for 'https://git.example/r.git/'".into(), Access),
        (FETCH, "fatal: could not read Username for 'https://git.example': terminal prompts disabled".into(), Access),
        (PUSH, "remote: Write access to repository not granted.\nfatal: unable to access 'https://git.example/r.git/': The requested URL returned error: 403".into(), Access),
        (FETCH, format!("ssh: Could not resolve hostname git.example: nodename nor servname provided, or not known\r\n{unread}"), Network),
        (FETCH, format!("ssh: connect to host git.example port 22: Connection refused\r\n{unread}"), Network),
        (FETCH, "fatal: unable to access 'https://git.example/r.git/': Could not resolve host: git.example".into(), Network),
        (FETCH, "fatal: unable to access 'https://127.0.0.1:9/r/': Failed to connect to 127.0.0.1 port 9 after 0 ms: Couldn't connect to server".into(), Network),
        (FETCH, format!("ERROR: Repository not found.\n{unread}"), NoRepository),
        (FETCH, "remote: Repository not found.\nfatal: repository 'https://git.example/r.git/' not found".into(), NoRepository),
        (FETCH, format!("remote: \nremote: ERROR: The project you were looking for could not be found or you don't have permission to view it.\nremote: \n{unread}"), NoRepository),
        (FETCH, format!("fatal: '../r.git' does not appear to be a git repository\n{unread}"), NoRepository),
        (FETCH, "fatal: couldn't find remote ref refs/heads/gone".into(), NoBranch),
        (FETCH, "error: cannot lock ref 'refs/remotes/origin/main': Unable to create '/r/.git/refs/remotes/origin/main.lock': File exists.\n\nAnother git process seems to be running".into(), Locked),
        (PULL, "error: Your local changes to the following files would be overwritten by merge:\n\tfile\nPlease commit your changes or stash them before you merge.\nAborting".into(), Changes),
        (PULL, "error: The following untracked working tree files would be overwritten by merge:\n\tfile\nAborting".into(), Untracked),
        (PULL, "error: cannot pull with rebase: You have unstaged changes.\nerror: Please commit or stash them.".into(), Changes),
        (&["pull"], "CONFLICT (content): Merge conflict in file\nAutomatic merge failed; fix conflicts and then commit the result.".into(), Conflict),
        (PULL, "error: You have not concluded your merge (MERGE_HEAD exists).\nhint: x\nfatal: Exiting because of unfinished merge.".into(), Unfinished),
        (PULL, "From local\nfatal: Not possible to fast-forward, aborting.\r\n".into(), Diverged),
        (PULL, "fatal: Need to specify how to reconcile divergent branches.\n".into(), Diverged),
    ] {
        let found = told(args, &text, true);
        assert_eq!(found.reason, Some(reason), "{text}");
        let whole = found.to_string();
        assert!(whole.starts_with(&found.sentence), "{whole}");
        assert_eq!(whole.contains('\n'), reason != Diverged, "{whole}");
        assert!(!whole.contains("alice@"), "{whole}");
    }
    assert_eq!(
        told(
            PULL,
            "fatal: Not possible to fast-forward, aborting.",
            false
        )
        .to_string(),
        PULL_DIVERGED
    );

    // Windows words the status differently.
    let nothing_said = format!("Git push failed ({}).", ExitStatus::default());
    let refusal = "fatal: Not possible to fast-forward, aborting.";
    for (args, text, sentence) in [
        // The words of a server, of a branch, and of a hook that does not exist.
        (PULL, format!("remote: {refusal}"), format!("Git pull failed: remote: {refusal}")),
        (PULL, format!("{refusal}\nfatal: something else"), "Git pull failed: fatal: something else".into()),
        (&["pull"], refusal.into(), format!("Git pull failed: {refusal}")),
        (FETCH, format!("remote: Permission denied (publickey).\nremote: CONFLICT (\n{unread}"), "Git fetch failed: remote: CONFLICT (".into()),
        (FETCH, format!("remote: Host key verification failed.\nkex_exchange_identification: read: Connection reset by peer\n{unread}"), "Git fetch failed: kex_exchange_identification: read: Connection reset by peer".into()),
        (FETCH, "From local\n ! [new branch]      a/b        -> origin/a/b  (unable to update local ref)\nerror: some local refs could not be updated; try running\n 'git remote prune origin' to remove any old, conflicting branches".into(), "Git fetch failed: ! [new branch]      a/b        -> origin/a/b  (unable to update local ref)".into()),
        (FETCH, "fatal: write error: No space left on device\nfatal: fetch-pack: invalid index-pack output".into(), "Git fetch failed: fatal: write error: No space left on device".into()),
        (FETCH, " ! [rejected]        main       -> origin/main  (non-fast-forward)\n   a..b  x -> origin/x".into(), "Git fetch failed: ! [rejected]        main       -> origin/main  (non-fast-forward)".into()),
        (PUSH, format!("error: RPC failed; HTTP 413 curl 22 The requested URL returned error: 413\nfatal: the remote end hung up unexpectedly\nEverything up-to-date\n{ended}"), "Git push failed: error: RPC failed; HTTP 413 curl 22 The requested URL returned error: 413".into()),
        // After a hook that passed, or said these things itself.
        (PUSH, format!("CONFLICT (content)\n{refused} (failed)\nb\nc\nd\ne\nfatal: bad revision\n{ended}"), "Git push failed: fatal: bad revision".into()),
        (PUSH, format!("Permission denied (publickey).\nTo https://git.example/r.git\n ! [remote failure] HEAD -> main (remote failed to report status)\n{ended}"), "Git push failed: ! [remote failure] HEAD -> main (remote failed to report status)".into()),
        (PUSH, "Permission denied (publickey).\nclient_loop: send disconnect: Broken pipe\nfatal: the remote end hung up unexpectedly".into(), "Git push failed: client_loop: send disconnect: Broken pipe".into()),
        (PUSH, String::new(), nothing_said.clone()),
    ] {
        let found = told(args, &text, true);
        assert_eq!((found.reason, &found.sentence), (None, &sentence), "{text}");
    }
    // The hint at a hook is not enough.
    let silent = told(PUSH, ended, false);
    assert_eq!((silent.reason, &*silent.sentence), (None, &*nothing_said));
    assert_eq!(
        silent.output,
        "error: failed to push some refs to 'https://git.example/r.git'"
    );
    // One line is not said twice.
    assert!(!told(FETCH, "fatal: odd", false).to_string().contains('\n'));
}

#[test]
fn another_device_gets_only_sentences_of_ruca() {
    let gone = b"fatal: couldn't find remote ref refs/pull/7/head\n";
    assert_eq!(
        sentence(&["fetch"], gone),
        Some(Reason::NoBranch.sentence())
    );
    assert_eq!(sentence(&["fetch"], b"fatal: \xff token=abc"), None);
}

#[test]
fn the_end_of_much_output_is_kept_without_half_a_secret() {
    let end_of = |text: String| heard(&listen(io::Cursor::new(text)));
    let secret = "hunter2".repeat(8);
    let address = format!("https://alice:{secret}@git.example/r ");
    // Wherever the cuts fall, one of the addresses is under them.
    let much = format!("start\n{}\n{}", address.repeat(4_000), "강".repeat(1_000));
    let (text, cut) = end_of(format!("{much}\nerror: last\n"));
    assert!(cut && text.len() <= WINDOW + 8);
    let found = explain(&["push"], ExitStatus::default(), &text, cut, || false);
    let output = found.output;
    assert!(output.starts_with(CUT) && output.ends_with("강\nerror: last"));
    assert!(output.len() < LIMIT + 100 && output.contains(" https://git.example/r "));
    assert!(!output.contains("hunter") && !output.contains("alice") && !output.contains("start"));
    assert_eq!(found.sentence, "Git push failed: error: last");
    // A line without an end, and one of nothing but colours.
    for line in ["x", "\x1b[0m"] {
        let (text, cut) = end_of(format!("{}\nlast\n", line.repeat(1024 * 1024)));
        let found = explain(&["push"], ExitStatus::default(), &text, cut, || false);
        assert!(found.output.ends_with("last") && found.output.len() < LIMIT + 100);
        assert_eq!(found.sentence, "Git push failed: last");
    }
    assert_eq!(end_of("all\n".into()), ("all".to_owned(), false));
}

fn run(path: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    cmd.current_dir(path).args(args);
    let out = cmd.output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {said}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A checkout with one commit that is not on its `origin`, and that remote.
fn ahead() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::canonical_path(dir.path()).unwrap();
    let (work, remote) = (root.join("work"), root.join("remote.git"));
    run(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    run(&root, &["init", "-q", "-b", "main", "work"]);
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.hooksPath", ".git/hooks"),
    ] {
        run(&work, &["config", key, value]);
    }
    run(&work, &["remote", "add", "origin", "../remote.git"]);
    run(&work, &["commit", "-q", "--allow-empty", "-m", "first"]);
    run(&work, &["push", "-q", "-u", "origin", "main"]);
    run(&work, &["commit", "-q", "--allow-empty", "-m", "second"]);
    (dir, work, remote)
}

const PUSH: Operation = Operation::Push {
    force_with_lease: false,
};

fn failed(done: io::Result<Target>) -> (Option<Reason>, String) {
    let error = done.err().expect("this fails");
    let reason = why(&error).expect("Git was asked").reason;
    assert!(error.to_string().starts_with(&brief(&error)));
    (reason, error.to_string())
}

#[test]
fn git_itself_says_these_things() {
    let (dir, work, remote) = ahead();
    let theirs = run(
        &work,
        &["commit-tree", "HEAD^{tree}", "-p", "HEAD~1", "-m", "theirs"],
    );
    run(
        &work,
        &[
            "push",
            "-q",
            "origin",
            &format!("{theirs}:refs/heads/other"),
        ],
    );
    run(&remote, &["update-ref", "refs/heads/main", &theirs]);
    let push = |to| failed(transfer(&work, PUSH, Some(to), Some("main")));
    let fetch = |from| failed(transfer(&work, Operation::Fetch, Some(from), None));
    let (reason, said) = push("origin");
    assert_eq!(reason, Some(Reason::Ahead));
    assert!(
        said.contains("! [rejected]") && said.contains("(non-fast-forward)"),
        "{said}"
    );
    let pull = |branch| {
        let pull = Operation::Pull { ff_only: true };
        failed(transfer(&work, pull, Some("origin"), Some(branch)))
    };
    assert_eq!(
        pull("main"),
        (Some(Reason::Diverged), PULL_DIVERGED.to_owned())
    );
    assert_eq!(pull("nowhere").0, Some(Reason::NoBranch));

    run(&work, &["remote", "add", "gone", "../gone.git"]);
    assert_eq!(push("gone").0, Some(Reason::NoRepository));
    assert_eq!(fetch("gone").0, Some(Reason::NoRepository));

    let lock = work.join(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    run(&remote, &["update-ref", "refs/heads/next", "main"]);
    run(&work, &["branch", "-q", "next", "main~1"]);
    run(&work, &["symbolic-ref", "HEAD", "refs/heads/next"]);
    assert_eq!(pull("next").0, Some(Reason::Locked));
    std::fs::remove_file(lock).unwrap();

    // SSH is played by a shell that is known, as a new program is looked at for long on macOS.
    run(&work, &["config", "ssh.variant", "simple"]);
    run(
        &work,
        &[
            "remote",
            "add",
            "ssh",
            "ssh://alice:hunter2@git.example.invalid/r.git",
        ],
    );
    for (says, reason) in [
        (
            "alice@git.example.invalid: Permission denied (publickey).",
            Some(Reason::Access),
        ),
        ("ERROR: Repository not found.", Some(Reason::NoRepository)),
        (
            "ssh: connect to host git.example.invalid port 22: No route to host",
            Some(Reason::Network),
        ),
        ("Host key verification failed.", Some(Reason::HostKey)),
        ("banner exchange: Connection timed out", None),
    ] {
        let ssh =
            format!("sh -c 'echo \"{says}\" >&2; echo to alice:hunter2@x: >&2; exit 255' ssh");
        run(&work, &["config", "core.sshCommand", &ssh]);
        for (found, said) in [push("ssh"), fetch("ssh")] {
            assert_eq!(found, reason, "{said}");
            assert!(
                said.contains("Could not read from remote repository."),
                "{said}"
            );
            assert!(!said.contains("alice") && said.contains("to x:"), "{said}");
        }
    }
    drop(dir);
}

/// The hook itself stays the same file, as macOS looks at a new program for long.
#[cfg(unix)]
fn hook(repository: &Path, name: &str, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let hook = repository.join("hooks").join(name);
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(hook.with_extension("script"), script).unwrap();
    if !hook.exists() {
        std::fs::write(&hook, "#!/bin/sh\n. \"$0.script\"\n").unwrap();
        std::fs::set_permissions(hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn a_hook_is_named_with_its_output_and_keeps_the_language_of_the_user() {
    let (_dir, work, remote) = ahead();
    let push = || failed(transfer(&work, PUSH, None, None));
    // What it leaves running holds nothing up.
    let script = "echo language ${LC_ALL-none} >&2\necho 2 tests\necho tests failed: https://alice:hunter2@git.example/r > /dev/stderr\nsleep 100 &\nexit 1";
    hook(&work.join(".git"), "pre-push", script);
    let asked = std::time::Instant::now();
    let (reason, said) = push();
    assert_eq!(reason, Some(Reason::Hook));
    let language = std::env::var("LC_ALL").unwrap_or("none".into());
    let told = format!(
        "Pre-push hook failed.\n\nlanguage {language}\n2 tests\ntests failed: https://git.example/r\nerror: failed to push some refs to "
    );
    assert!(said.starts_with(&told), "{said}");
    assert!(asked.elapsed() < std::time::Duration::from_secs(90));

    // It passes, and the one of the server refuses.
    hook(
        &work.join(".git"),
        "pre-push",
        "echo Permission denied '(publickey).'",
    );
    hook(
        &remote,
        "pre-receive",
        "echo not on a Friday; echo password=hunter2; exit 1",
    );
    let (reason, said) = push();
    assert_eq!(reason, Some(Reason::Refused));
    let first = "The server refused the push (pre-receive hook declined).\n\nPermission denied";
    assert!(said.starts_with(first), "{said}");
    assert!(
        said.contains("\nremote: not on a Friday\nremote: password=[removed]\n"),
        "{said}"
    );
    hook(
        &remote,
        "pre-receive",
        "echo error: GH006: Protected branch update failed; exit 1",
    );
    assert_eq!(push().0, Some(Reason::Protected));
    hook(&remote, "pre-receive", "exit 0");
    transfer(&work, PUSH, None, None).unwrap();
}

#[test]
fn git_finds_no_translation_and_the_language_of_hooks_is_the_one_ruca_has() {
    for language in [None, Some("ko_KR.UTF-8")] {
        let mut cmd = crate::git::git(Path::new("."));
        speak_english(&mut cmd, language.map(OsString::from));
        let set = |name: &str| cmd.get_envs().find(|(key, _)| *key == name).unwrap().1;
        assert_eq!(set("LC_ALL"), language.map(OsString::from).as_deref());
        assert!(!Path::new(set("GIT_TEXTDOMAINDIR").unwrap()).is_dir());
    }
}
