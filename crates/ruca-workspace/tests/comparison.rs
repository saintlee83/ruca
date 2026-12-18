use ruca_workspace::comparison::{self, Base, Scope};
use std::{fs, io, path::Path, process::Command};

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-C")
        .arg(path)
        .args([
            "-c",
            "user.name=Comparison Test",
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
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn repo() -> io::Result<tempfile::TempDir> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path();
    git(path, &["init", "-q", "-b", "main"]);
    fs::write(path.join("file"), "base\n")?;
    git(path, &["add", "file"]);
    git(path, &["commit", "-qm", "base"]);
    git(path, &["switch", "-qc", "topic"]);
    fs::write(path.join("file"), "base\ncommitted\n")?;
    git(path, &["commit", "-qam", "work"]);
    git(path, &["branch", "release"]);
    Ok(tmp)
}

#[test]
fn explicit_branch_controls_both_endpoints_without_touching_the_checkout() -> io::Result<()> {
    let tmp = repo()?;
    let path = tmp.path();
    git(path, &["branch", "--set-upstream-to=release"]);
    git(path, &["tag", "main", "HEAD"]);
    fs::write(path.join("file"), "base\n")?;
    fs::write(path.join("staged"), "index\n")?;
    git(path, &["add", "staged"]);
    let before = || {
        (
            git(path, &["branch", "--show-current"]),
            git(path, &["rev-parse", "HEAD"]),
            git(path, &["status", "--porcelain=v1"]),
            fs::read(path.join(".git/index")).unwrap(),
            fs::read(path.join("file")).unwrap(),
        )
    };
    let original = before();
    assert_eq!(
        comparison::defaults(path, true)?.reference.unwrap(),
        "refs/heads/release"
    );
    assert_eq!(
        comparison::defaults(path, false)?.reference.unwrap(),
        "refs/heads/main"
    );
    let main = Base::Branch("refs/heads/main".into());
    let (reference, committed) = comparison::read(path, &main, Scope::Committed)?;
    assert_eq!(reference, "refs/heads/main");
    assert!(committed.text.contains("+committed"));
    assert!(!committed.text.contains("+index"));
    let (_, all) = comparison::read(path, &main, Scope::WorkingTree)?;
    assert!(!all.text.contains("committed") && all.text.contains("+index"));
    let (tracking, since_upstream) = comparison::read(path, &Base::Upstream, Scope::Committed)?;
    assert_eq!(tracking, "refs/heads/release");
    assert!(since_upstream.text.is_empty());
    let (_, edits) = comparison::read(path, &Base::Upstream, Scope::WorkingTree)?;
    assert!(edits.text.contains("-committed") && edits.text.contains("+index"));
    assert_eq!(before(), original);
    Ok(())
}

#[test]
fn search_resolves_live_local_and_remote_refs_unambiguously() -> io::Result<()> {
    let tmp = repo()?;
    let path = tmp.path();
    git(path, &["branch", "origin/release", "main"]);
    git(path, &["update-ref", "refs/remotes/origin/release", "HEAD"]);
    git(
        path,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/release",
        ],
    );
    git(path, &["branch", "기능/수정"]);
    git(path, &["remote", "add", "origin", "first"]);
    assert!(!comparison::defaults(path, false)?.multiple_remotes);
    git(path, &["remote", "add", "review", "second"]);
    assert!(comparison::defaults(path, false)?.multiple_remotes);
    assert_eq!(
        comparison::search(path, "ORIGIN/Release")?,
        ["refs/heads/origin/release", "refs/remotes/origin/release"]
    );
    assert_eq!(
        comparison::search(path, "refs/remotes/origin")?,
        ["refs/remotes/origin/release"]
    );
    assert_eq!(comparison::search(path, "수정")?, ["refs/heads/기능/수정"]);
    assert!(comparison::search(path, "*").unwrap().is_empty());
    assert_eq!(
        comparison::defaults(path, true)?.reference.unwrap(),
        "refs/remotes/origin/release"
    );
    let (local, remote) = ("refs/heads/origin/release", "refs/remotes/origin/release");
    for (name, changed) in [(local, true), (remote, false)] {
        comparison::validate(path, name)?;
        let (_, patch) = comparison::read(path, &Base::Branch(name.into()), Scope::Committed)?;
        assert_eq!(patch.text.contains("+committed"), changed);
    }
    git(path, &["update-ref", "-d", remote]);
    assert!(comparison::validate(path, remote).is_err());
    assert!(comparison::read(path, &Base::Branch(remote.into()), Scope::Committed).is_err());
    Ok(())
}

#[test]
fn bad_refs_and_disconnected_histories_do_not_silently_fall_back() -> io::Result<()> {
    let tmp = repo()?;
    let path = tmp.path();
    let unrelated = git(path, &["commit-tree", "HEAD^{tree}", "-m", "another root"]);
    git(path, &["update-ref", "refs/heads/separate", &unrelated]);
    for value in [
        "",
        "HEAD",
        "main",
        "refs/heads/main~1",
        "refs/heads/main..HEAD",
        "--stat",
        "refs/tags/main",
        "refs/heads/not-here",
        "refs/heads/separate",
        "refs/heads/main\n--cached",
    ] {
        assert!(comparison::validate(path, value).is_err(), "{value:?}");
        assert!(
            comparison::read(path, &Base::Branch(value.to_owned()), Scope::WorkingTree).is_err(),
            "{value:?}"
        );
    }
    assert_eq!(git(path, &["branch", "--show-current"]), "topic");
    assert!(git(path, &["status", "--porcelain"]).is_empty());
    Ok(())
}

#[test]
fn exact_matches_survive_the_result_limit_and_shell_metacharacters_are_literal() -> io::Result<()> {
    let tmp = repo()?;
    let path = tmp.path();
    for n in 0..22 {
        git(path, &["branch", &format!("earlier/{n}/origin/release")]);
    }
    git(path, &["branch", "origin/release", "main"]);
    git(path, &["update-ref", "refs/remotes/origin/release", "HEAD"]);
    let results = comparison::search(path, "origin/release")?;
    assert_eq!(results.len(), 20);
    assert_eq!(
        &results[..2],
        ["refs/heads/origin/release", "refs/remotes/origin/release"]
    );
    assert!(comparison::search(path, &"한".repeat(700)).is_err());
    assert!(comparison::search(path, "re*")?.is_empty());
    assert!(comparison::search(path, "--output=unsafe")?.is_empty());
    assert!(!path.join("unsafe").exists());
    Ok(())
}
