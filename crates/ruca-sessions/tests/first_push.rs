//! Both launch paths use the real worker. The only possible transport is a local directory.
#![cfg(unix)]
use ruca_sessions::{Store, chat::Provider, plain_transcript};
use ruca_workspace::lineage::{Checkout, CreationSource};
use std::{
    env, fs, io,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[path = "fixtures/program.rs"]
mod program;

const WORKER: &str = env!("CARGO_BIN_EXE_ruca-session");

#[test]
fn first_push() -> io::Result<()> {
    if env::var_os("RUCA_TEST_FIRST_PUSH").is_some() {
        return exercise();
    }
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let path = env::var_os("PATH").unwrap();
    let bin = root.join("bin");
    fs::create_dir(&bin)?;
    fs::write(
        bin.join("claude"),
        r#"#!/bin/sh
cat > /dev/null
git push || exit 1
echo '{"type":"result","subtype":"success","is_error":false,"session_id":"11111111-1111-4111-8111-111111111111","result":"ok"}'
"#,
    )?;
    program::executable(bin.join("claude"))?;
    let path = env::join_paths([bin].into_iter().chain(env::split_paths(&path))).unwrap();
    let output = Command::new(env::current_exe()?)
        .env_clear()
        .env("RUCA_TEST_FIRST_PUSH", "1")
        .env("RUCA_HOME", root.join("private profile"))
        .env("HOME", &root)
        .env("PATH", path)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("settings"))
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(&root)
        .args(["--exact", "first_push", "--nocapture"])
        .output()?;
    assert!(output.status.success(), "{output:?}");
    Ok(())
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?} {out:?}");
    String::from_utf8(out.stdout).unwrap().trim_end().into()
}

fn exercise() -> io::Result<()> {
    let root = env::current_dir()?;
    let repo = root.join("local repo");
    let bare = root.join("bare");
    let settings = root.join("settings");
    assert_eq!(
        env::var_os("GIT_CONFIG_GLOBAL").as_deref(),
        Some(settings.as_os_str())
    );
    assert_eq!(env::var("GIT_ALLOW_PROTOCOL").as_deref(), Ok("file"));
    let sessions = Store::at(&root.join("private profile"))?;
    let catalog = ruca_workspace::Store::new(root.join("private profile"));
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-qm", "base", "--allow-empty"]);
    git(&root, &["init", "--bare", "-q", "bare"]);
    git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    let project = catalog.add(&repo)?;
    let new = |branch: &str| -> io::Result<_> {
        let work = catalog.create_worktree(&project, branch, None)?;
        let pin = Checkout::read(&repo, &work.path)?;
        assert!(catalog.first_push(&work.path).is_none());
        catalog.record_new_branch_creation(&project, &work, &pin, CreationSource::Desktop)?;
        Ok(work.path)
    };
    let old = new("reused")?;
    let place = old.to_str().unwrap();
    assert!(catalog.first_push(&old).is_some());
    git(&repo, &["worktree", "remove", place]);
    git(&repo, &["worktree", "add", "-q", place, "reused"]);
    assert!(catalog.first_push(&old).is_none());
    git(&repo, &["branch", "existing"]);
    let existing = catalog.create_worktree_on_branch(&project, "existing", None, None)?;
    let pin = Checkout::read(&repo, &existing.path)?;
    catalog.record_workspace_creation(&project, &existing, &pin, CreationSource::Desktop)?;
    assert!(catalog.first_push(&existing.path).is_none());

    // A rename made by Ruca follows the branch. A subsequent manual rename does not.
    let made = catalog.create_worktree(&project, "me/workspace-1234", None)?;
    let pin = Checkout::read(&repo, &made.path)?;
    catalog.remember_made_up_name(&project, &made, &pin)?;
    catalog.record_new_branch_creation(&project, &made, &pin, CreationSource::Desktop)?;
    let target = ruca_workspace::auto_name::Target::made_up(&catalog, &made.path).unwrap();
    let named = target.name(&catalog, "fix-tracking")?.unwrap();
    assert_eq!(named.branch, "me/fix-tracking");
    assert_eq!(catalog.first_push(&made.path).unwrap().1, named.branch);
    git(&made.path, &["branch", "-m", "chosen"]);
    assert!(catalog.first_push(&made.path).is_none());

    let work = new("feature/test")?;
    let launch = |cwd: &Path, script: &str, vars: &[_]| -> io::Result<()> {
        let args = ["/bin/sh".into(), "-ec".into(), script.into()];
        let session = sessions.start_for_desktop(&work, cwd, &args, vars, Path::new(WORKER))?;
        session.wait_stopped(Instant::now() + Duration::from_secs(30))?;
        assert_eq!(
            session.info()?.exit_code,
            Some(0),
            "{}",
            plain_transcript(&session.transcript()?)
        );
        Ok(())
    };
    let terminal = |cwd: &Path, script: &str| launch(cwd, script, &[]);
    assert!(catalog.first_push(&repo).is_none());
    let config = repo.join(".git/config");
    let before = fs::read(&config)?;
    let sub = work.join("sub");
    fs::create_dir(&sub)?;
    terminal(
        &sub,
        r#"
test "$(git config --get push.autoSetupRemote)" = true
git init -q -b feature/test nested
test -z "$(git -C nested config --get push.autoSetupRemote)"
git switch -qc another
test -z "$(git config --get push.autoSetupRemote)"
git switch -q feature/test
test "$(git config --get push.autoSetupRemote)" = true
"#,
    )?;
    assert_eq!(fs::read(&config)?, before);
    let admin = git(&work, &["rev-parse", "--absolute-git-dir"]);
    assert!(!Path::new(&admin).join("config.worktree").exists());
    let setting = "push.autoSetupRemote";
    let supplied = [
        ("GIT_CONFIG_COUNT".into(), "1".into()),
        ("GIT_CONFIG_KEY_0".into(), setting.into()),
        ("GIT_CONFIG_VALUE_0".into(), "false".into()),
    ];
    launch(
        &work,
        r#"test "$(git config --get push.autoSetupRemote)" = false"#,
        &supplied,
    )?;
    for file in [&config, &settings] {
        let file = file.to_str().unwrap();
        git(&work, &["config", "--file", file, setting, "false"]);
        terminal(
            &work,
            r#"test "$(git config --get push.autoSetupRemote)" = false"#,
        )?;
        git(&work, &["config", "--file", file, "--unset", setting]);
    }
    git(&work, &["remote", "add", "fork", bare.to_str().unwrap()]);
    assert!(catalog.first_push(&work).is_none());
    git(&work, &["config", "branch.feature/test.remote", "fork"]);
    git(
        &work,
        &["config", "branch.feature/test.merge", "refs/heads/other"],
    );
    terminal(
        &work,
        r#"test -z "$(git config --get push.autoSetupRemote)""#,
    )?;
    git(
        &work,
        &["config", "--remove-section", "branch.feature/test"],
    );
    git(&work, &["remote", "remove", "fork"]);
    git(
        &work,
        &["update-ref", "refs/remotes/origin/feature/test", "HEAD"],
    );
    assert!(catalog.first_push(&work).is_none());
    git(
        &work,
        &["update-ref", "-d", "refs/remotes/origin/feature/test"],
    );

    // These settings affect fetch, including in a clone made with --no-tags.
    git(&work, &["config", "remote.origin.prune", "true"]);
    git(&work, &["config", "remote.origin.tagOpt", "--no-tags"]);
    // No -u and no remote name supplied by the terminal or the agent.
    terminal(&work, "git push")?;
    let upstream = |at: &Path| git(at, &["rev-parse", "--abbrev-ref", "@{u}"]);
    assert_eq!(upstream(&work), "origin/feature/test");
    assert!(catalog.first_push(&work).is_none());
    let agent = new("agent")?;
    let chats = sessions.chats()?;
    let chat = chats.create(&agent, Provider::Claude)?;
    chats.send(chat, "Publish", Path::new(WORKER))?;
    let until = Instant::now() + Duration::from_secs(90);
    loop {
        let rows = chats.history(chat, None, 1)?;
        match rows[0].state.as_str() {
            "completed" => break,
            "queued" | "running" if Instant::now() < until => {
                thread::sleep(Duration::from_millis(20))
            }
            _ => panic!("{rows:?}"),
        }
    }
    assert_eq!(upstream(&agent), "origin/agent");
    assert_eq!(
        git(&bare, &["branch", "--format=%(refname:short)"]),
        "agent\nfeature/test"
    );
    let shared = fs::read_to_string(config)?.to_lowercase();
    assert!(!shared.contains("autosetupremote") && !shared.contains("worktreeconfig"));
    assert!(!shared.contains("includeif"));
    Ok(())
}
