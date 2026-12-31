//! Exercise Git's real conditional includes, without pushing or starting a PTY.
use super::offer;
use ruca_workspace::{
    Store, canonical_path,
    lineage::{Checkout, CreationSource},
};
use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    process::Command,
};

#[test]
fn first_push_follows_the_created_branch() -> io::Result<()> {
    const CHILD: &str = "RUCA_FIRST_PUSH_SCOPE_FIXTURE";
    if let Some(dir) = env::var_os(CHILD) {
        let root = Path::new(&dir);
        assert_eq!(env::var_os("HOME").as_deref(), Some(root.as_os_str()));
        assert_eq!(env::var("GIT_ALLOW_PROTOCOL").as_deref(), Ok("file"));
        assert_eq!(
            env::var_os("GIT_CONFIG_GLOBAL"),
            Some(root.join("personal").into_os_string())
        );
        return exercise(root);
    }

    // The workspace store launches Git itself. Isolate the whole test, including those probes.
    let temp = tempfile::tempdir()?;
    let root = canonical_path(temp.path())?;
    let mut child = Command::new(env::current_exe()?);
    child.env_clear().current_dir(&root);
    let inherited = [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "RUST_MIN_STACK",
    ];
    for name in inherited {
        if let Some(value) = env::var_os(name) {
            child.env(name, value);
        }
    }
    let local = [
        CHILD,
        "HOME",
        "USERPROFILE",
        "XDG_CONFIG_HOME",
        "TMPDIR",
        "TEMP",
        "TMP",
    ];
    child.envs(local.map(|name| (name, &root)));
    let out = child
        .env("RUCA_HOME", root.join("profile"))
        .env("GIT_CONFIG_GLOBAL", root.join("personal"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .args([
            "--exact",
            "first_push::tests::first_push_follows_the_created_branch",
            "--nocapture",
        ])
        .output()?;
    assert!(
        out.status.success() && root.join("checked").is_file(),
        "{out:?}"
    );
    Ok(())
}

fn git(at: &Path, args: &[&str]) -> io::Result<()> {
    let out = Command::new("git").current_dir(at).args(args).output()?;
    assert!(out.status.success(), "{args:?} {out:?}");
    Ok(())
}

fn setting(cmd: &mut Command, at: &Path, expected: Option<&str>) -> io::Result<()> {
    let out = cmd.current_dir(at).output()?;
    let code = if expected.is_some() { 0 } else { 1 };
    assert_eq!(out.status.code(), Some(code), "{at:?} {out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        expected.unwrap_or("")
    );
    Ok(())
}

fn exercise(root: &Path) -> io::Result<()> {
    let profile = root.join("profile");
    let global = root.join("personal");
    let personal = b"[user]\nname = Fixture\nemail = test@example.invalid\n";
    fs::File::create_new(&global)?.write_all(personal)?;
    let repo = root.join("original");
    let other = root.join("unrelated");
    git(root, &["init", "-q", "-b", "main", "original"])?;
    git(root, &["init", "-q", "-b", "feature/new", "unrelated"])?;
    git(root, &["init", "-q", "--bare", "origin.git"])?;
    for path in [&repo, &other] {
        git(path, &["commit", "-qm", "base", "--allow-empty"])?;
    }
    git(&repo, &["branch", "other"])?;
    let origin = root.join("origin.git");
    git(
        &repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    )?;
    // A clone with --no-tags and fetch pruning still has the usual push destination.
    git(&repo, &["config", "remote.origin.tagOpt", "--no-tags"])?;
    git(&repo, &["config", "remote.origin.prune", "true"])?;
    let config = fs::read(repo.join(".git/config"))?;
    let store = Store::new(profile.clone());
    let project = store.add(&repo)?;
    store.set_worktree_folder(&repo, Some(Path::new(".ruca/worktrees")))?;
    let tree = store.create_worktree(&project, "feature/new", None)?;
    let pin = Checkout::read(&repo, &tree.path)?;
    store.record_new_branch_creation(&project, &tree, &pin, CreationSource::Desktop)?;

    let get = ["config", "--get", "push.autoSetupRemote"];
    let check = |main: &Path, work: &Path| -> io::Result<()> {
        let session = tempfile::tempdir_in(&profile)?;
        let mut cmd = Command::new("git");
        cmd.args(get);
        setting(&mut cmd, work, None)?;
        offer(&mut cmd, &profile, session.path());
        setting(&mut cmd, work, Some("true"))?;
        setting(&mut cmd, main, None)?;
        setting(&mut cmd, &other, None)?;
        git(work, &["switch", "-q", "other"])?;
        setting(&mut cmd, work, None)?;
        git(work, &["switch", "-q", "feature/new"])?;
        setting(&mut cmd, work, Some("true"))?;
        assert_eq!(fs::read(main.join(".git/config"))?, config);
        assert_eq!(fs::read(&global)?, personal);
        Ok(())
    };
    check(&repo, &tree.path)?;

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let tree = {
        store.remember_project_directory(&project, std::iter::once(&tree))?;
        let moved = root.join("new place");
        let work = moved.join(tree.path.strip_prefix(&repo).unwrap());
        fs::rename(&repo, &moved)?;
        let plan = store.review_reconnect(&project, &moved)?;
        plan.commit(&store, |_, repair| repair())?;
        check(&moved, &work)?;
        work
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let tree = tree.path;

    let opted_out = b"[push]\nautoSetupRemote = false\n";
    fs::write(&global, opted_out)?;
    let session = tempfile::tempdir_in(&profile)?;
    let mut cmd = Command::new("git");
    cmd.current_dir(&tree).args(get);
    offer(&mut cmd, &profile, session.path());
    setting(&mut cmd, &tree, Some("false"))?;
    assert_eq!(fs::read(global)?, opted_out);
    fs::File::create_new(root.join("checked"))?.write_all(b"ok")
}
